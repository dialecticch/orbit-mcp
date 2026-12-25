//! One owner signature for the spending plan and the limits, through the
//! Service, on a temporary state directory against a local RPC stand-in: the
//! limits are always shown and only ever a carry-over or the first limits
//! this approval drafted; first setup is answered on the owner page; a new
//! Safe takes exactly the existing Safe's wallets; the limits are written
//! before the plan, and nothing is written (nor the question used up) when a
//! check of either half fails.
use super::*;
use crate::onboard::funding_plan::{Kind, Line, Record, Status};
use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};
use crate::onboard::rpc_stub_tests_support as rpc;
use crate::tools::owner_chat_steps_tests::{
    NORTH, code, owner, sign, signed_service, signed_service_stub, signed_service_with, stranger,
};
use alloy::primitives::U256;

const OPERATOR: Address = Address::repeat_byte(0x0a);
const TOKEN: [u8; 32] = [0x5e; 32];
const CHAT: Surface = Surface::Chat;
const PAGE: Surface = Surface::OwnerPage;

fn key() -> Vec<u8> {
    crate::owner::derive_funding_plan_key(alloy::primitives::hex::encode(TOKEN).as_bytes()).to_vec()
}

fn line_for(chain: &str, chain_id: u64, safe: Address) -> Line {
    Line {
        id: format!("guardian:{chain}"),
        kind: Kind::Guardian,
        chain: chain.into(),
        chain_id,
        from_chain: chain.into(),
        recipient: Some(Address::repeat_byte(2)),
        endpoint: None,
        safe_address: Some(safe),
        amount_cap: U256::from(300u64),
        deliver_cap: None,
        fee_cap: U256::from(20u64),
        reserve_kept: U256::from(200u64),
        gas_ceiling: Some(U256::from(10u64)),
        relay_fee_cap: None,
        top_up: None,
    }
}

fn line() -> Line {
    line_for("base", 8453, NORTH)
}

fn save_plan(dir: &std::path::Path, operator: Address, lines: Vec<Line>, issued_at: i64) -> Record {
    let r = Record::new(fp::Terms::new(operator, lines, issued_at)).unwrap();
    fp::replace(dir, &key(), &r, |_| Ok(())).unwrap();
    r
}

fn plan_status(dir: &std::path::Path) -> Status {
    fp::load(dir, &key()).unwrap().unwrap().status(now())
}

/// The owner's recorded setup answers on `chain`.
fn record_inputs(dir: &std::path::Path, chain: &str, signers: &[Address]) {
    Store::new(dir.join("quick-setup"))
        .put(&Receipt {
            state: QuickSetupState::CollectInputs,
            chain: chain.into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: Some(QuickSetupInputs {
                signers: signers.to_vec(),
                threshold: 1,
                tier: None,
                preset: Some("cautious".into()),
                balance_anchor: Some("10000".into()),
                allow_debt: Some(false),
            }),
        })
        .unwrap();
}

/// The prepared setup plan for `chain` (its packages and route), which
/// fixes the new Safe's currency before the Safe exists.
fn record_plan(dir: &std::path::Path, chain: &str) {
    let chain_id = crate::chain::chain_id_for(chain).unwrap();
    let mut ids = crate::onboard::setup_plan::required_package_ids(chain_id);
    if ids.is_empty() {
        ids = crate::onboard::setup_plan::required_package_ids(8453);
    }
    crate::onboard::setup_plan::record(
        dir,
        chain,
        &crate::onboard::setup_plan::SetupPlan {
            package_ids: ids,
            proposal_transport: crate::onboard::setup_plan::default_transport(chain),
        },
    )
    .unwrap();
}

fn ready(svc: &Service, dir: &std::path::Path, operator: Address) {
    svc.pipeline_handle().write().unwrap().operator = Some(operator);
    std::fs::write(
        dir.join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
}

/// The modules of the fixture Safes (`signed_service_stub` numbers them).
const NORTH_MODULE: Address = Address::with_last_byte(0xa0);
const SOUTH_MODULE: Address = Address::with_last_byte(0xa1);

/// What a module's `accountingCurrency()` answers on the stand-in (Orbit's
/// reference connection in these tests).
fn set_currency(stub: &rpc::Stub, module: Address, currency: Address) {
    use alloy::sol_types::{SolCall, SolValue};
    stub.lock().unwrap().calls_from.insert(
        (
            module,
            crate::chain::module::IMakinaXModule::accountingCurrencyCall::SELECTOR.to_vec(),
        ),
        (0, currency.abi_encode()),
    );
}

/// `north` on Base (owner: [`owner`]), counting value in the oracle's
/// US-dollar reference, this agent's wallet, the owner page's token, the
/// recorded setup answers, and a spending plan waiting for approval. No
/// limits yet: the combined question drafts the first ones.
async fn setup_stub(dir: &std::path::Path) -> (Service, Record, rpc::Stub) {
    let (svc, stub) = signed_service_stub(dir, &[("north", NORTH, vec![owner().address()])]).await;
    set_currency(&stub, NORTH_MODULE, Address::ZERO);
    ready(&svc, dir, OPERATOR);
    record_inputs(dir, "base", &[owner().address()]);
    let plan = save_plan(dir, OPERATOR, vec![line()], now());
    (svc, plan, stub)
}

async fn setup(dir: &std::path::Path) -> (Service, Record) {
    let (svc, plan, _) = setup_stub(dir).await;
    (svc, plan)
}

fn limits_active(svc: &Service) -> bool {
    svc.pipeline().mandates.active_global().is_some()
}

fn nonce_of(message: &str) -> String {
    message.rsplit('/').next().unwrap().to_string()
}

async fn approve_once(svc: &Service) -> Value {
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    svc.submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap()
}

#[tokio::test]
async fn one_signature_activates_the_limits_first_then_approves_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, plan) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    assert_eq!(asked["status"], "needs_owner_signature");
    assert_eq!(asked["changed"], false);
    // The limits rows, in plain words, always come with it, and
    // the agent is told to show them first.
    let rows = asked["mandate"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(
        asked["next"]
            .as_str()
            .unwrap()
            .starts_with("Show the owner")
    );
    // The basic values are in the signed line itself, with the digits the rows show.
    let row = |label: &str| {
        rows.iter()
            .find(|r| r["label"] == label)
            .and_then(|r| r["value"].as_str())
            .unwrap()
            .replace('$', "")
    };
    let head = format!(
        "Limits v1: at most {} per action and {} per day, at most {} actions an hour and {} a day, review above {} per action, counted in US dollars; your other first limits as shown to you",
        row("Most per action"),
        row("Most per day"),
        row("Most actions per hour"),
        row("Most actions per day"),
        row("Review above (per action)")
    );
    assert_eq!(asked["limits_change"], json!(head));
    assert_eq!(asked["limits_currency"], "usd-reference");
    let parts = &asked["check_code_parts"];
    assert_eq!(parts["plan_digest"], json!(format!("{:#x}", plan.digest)));
    assert_eq!(parts["proposal_id"], asked["proposal_id"]);
    assert_eq!(parts["safes"][0]["network"], "Base");
    assert_eq!(parts["safes"][0]["not_created_yet"], false);
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let lines: Vec<&str> = message.lines().collect();
    assert_eq!(lines[0], crate::onboard::setup_approval::FIRST_LINE);
    // The Safe exists and Orbit has its owner record: its line names the recorded key.
    assert_eq!(
        lines[1],
        format!(
            "Safe {} on Base (8453), approved by 1 key: {}",
            NORTH.to_checksum(None),
            owner().address().to_checksum(None)
        )
    );
    assert_eq!(
        parts["safes"][0]["owners"],
        json!([owner().address().to_checksum(None)])
    );
    assert_eq!(parts["safes"][0]["threshold"], 1);
    // No Safe in the message is not created yet: neither the answer nor the rows say so.
    assert_eq!(
        asked["who_signs"],
        "One wallet that controls every Safe in the message signs. Your agent's own wallet never counts."
    );
    assert!(
        rows.iter()
            .all(|r| !r["value"].as_str().unwrap().contains("not created yet"))
    );
    assert!(
        lines
            .iter()
            .any(|l| { l.starts_with(&format!("{head}. Plan valid until ")) })
    );
    assert!(lines.last().unwrap().starts_with(&format!(
        "Check code: {}/",
        parts["check_code"].as_str().unwrap()
    )));
    assert!(lines.len() <= crate::onboard::setup_approval::MAX_LINES);
    let confirm = asked["confirm"].as_str().unwrap().to_string();

    // The reference alone, or a stranger's signature: nothing changes and
    // the question still stands.
    let e = svc
        .submit_setup_approval(CHAT, &confirm, " ", None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_required");
    let s = sign(&stranger(), &message).await;
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &s, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);

    // The owner signs once: limits active, then the plan approved.
    let o = sign(&owner(), &message).await;
    let out = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "approved", "{out}");
    assert_eq!(out["owner_sentence"], APPROVED);
    assert_eq!(out["limits"]["approved"], true);
    assert_eq!(out["plan"]["status"], "active");
    let g = svc.pipeline().mandates.active_global().unwrap();
    assert_eq!(
        g.mandate.activation_keccak,
        Some(format!("{:?}", keccak256(message.as_bytes())))
    );
    assert_eq!(
        g.mandate.activated_by,
        Some(format!("{:?}", owner().address()))
    );
    assert_eq!(plan_status(dir.path()), Status::Active);
    // The audit names the surface.
    let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    assert!(audit.contains("setup_approval"), "{audit}");
    assert!(audit.contains("surface"), "{audit}");
    // The same answer again gets the first answer back; it
    // approves nothing again.
    let again = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(again, out);
    // Nothing else is waiting: another signature for it approves nothing.
    let s2 = sign(&stranger(), &message).await;
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &s2, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
}

/// The question waiting at first setup is asked with the action limits in its limits line,
/// right after the amount caps. A signature over the line as it read before the update can't
/// answer it; the owner signs the text asked now.
#[tokio::test]
async fn a_waiting_first_setup_is_asked_with_the_action_limits() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let rows = asked["mandate"].as_array().unwrap();
    let row = |label: &str| {
        rows.iter()
            .find(|r| r["label"] == label)
            .and_then(|r| r["value"].as_str())
            .unwrap()
            .to_string()
    };
    let named = format!(
        " per day, at most {} actions an hour and {} a day, ",
        row("Most actions per hour"),
        row("Most actions per day")
    );
    let line = message
        .lines()
        .find(|l| l.starts_with("Limits v1: "))
        .unwrap();
    assert!(line.contains(&named), "{line}");
    assert!(asked["limits_change"].as_str().unwrap().contains(&named));
    // The text as it read before: the same, without the action limits.
    let before = message.replacen(&named, " per day, ", 1);
    assert_ne!(before, message);
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let old = sign(&owner(), &before).await;
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &old, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");
    assert!(!limits_active(&svc));
    let o = sign(&owner(), &message).await;
    let out = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "approved", "{out}");
    assert_eq!(
        svc.pipeline()
            .mandates
            .active_global()
            .unwrap()
            .mandate
            .activation_keccak,
        Some(format!("{:?}", keccak256(message.as_bytes())))
    );
}

/// Two submits of the same question at once run one after the
/// other, and the second gets the first's answer, never "limits active,
/// plan not approved" for a plan the first approved.
#[tokio::test]
async fn two_submits_at_once_get_one_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let (a, b) = tokio::join!(
        svc.submit_setup_approval(CHAT, &confirm, &o, None),
        svc.submit_setup_approval(CHAT, &confirm, &o, None),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a["status"], "approved", "{a}");
    assert_eq!(a, b);
    assert_eq!(plan_status(dir.path()), Status::Active);
}

/// A kept answer is given back only on the surface that got
/// it, and its audit line says it was a repeat, not a new evaluation.
#[tokio::test]
async fn a_repeated_answer_is_kept_per_surface_and_audited_as_a_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let first = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(first["status"], "approved", "{first}");
    let audit = || std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let evaluated = |a: &str| a.matches("owner_signature").count();
    let before = audit();
    // The same answer on the same surface: the first answer, audited as a
    // repeat.
    let again = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(again, first);
    let after = audit();
    assert_eq!(evaluated(&after), evaluated(&before), "{after}");
    assert_eq!(after.matches("repeat_of_confirm").count(), 1, "{after}");
    // The same answer from the other surface gets the kept answer too
    // (never a false "nothing waiting" for what was just approved), also
    // audited as a repeat.
    let page = svc
        .submit_setup_approval(PAGE, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(page, first);
    let after = audit();
    assert_eq!(evaluated(&after), evaluated(&before), "{after}");
    assert_eq!(after.matches("repeat_of_confirm").count(), 2, "{after}");
}

/// A first-setup answer given on the owner page is never
/// handed back to chat, where first setup can't be answered; every other
/// repeat gets the kept answer.
#[test]
fn a_first_setup_page_answer_is_not_given_back_to_chat() {
    let kept = |surface, first_setup| Kept {
        answer: json!({"status": "approved"}),
        surface,
        first_setup,
    };
    assert_eq!(
        kept_answer_for(&kept(PAGE, true), CHAT),
        Err("owner_page_needed")
    );
    assert_eq!(
        kept_answer_for(&kept(PAGE, true), PAGE),
        Ok(json!({"status": "approved"}))
    );
    assert_eq!(
        kept_answer_for(&kept(PAGE, false), CHAT),
        Ok(json!({"status": "approved"}))
    );
    assert_eq!(
        kept_answer_for(&kept(CHAT, false), PAGE),
        Ok(json!({"status": "approved"}))
    );
}

/// A waiting limits proposal that changes the rules (or that
/// this approval didn't draft) never rides on the combined signature.
#[tokio::test]
async fn limits_that_change_the_rules_are_never_carried() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let looser = || crate::tools::write_tools::ProposeGlobalMandateArgs {
        based_on_proposal: None,
        carry_over: None,
        expected_base: None,
        answers: Default::default(),
        profile: Some(crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "900000".into(),
            risk: crate::policy::profile::RiskTier::Balanced,
            allow_debt: Some(false),
            no_review: false,
        }),
        accept_scope_contradiction: None,
        overrides: Default::default(),
    };
    // No limits yet, and a proposal this approval didn't draft.
    svc.propose_global_core(looser()).await.unwrap();
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("change your rules"), "{}", e.message);
    // Declined; the combined question drafts its own and goes through.
    let pending = svc.pending_limits_proposals().unwrap();
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .reject_proposal(&pending[0].id, now())
        .unwrap();
    assert_eq!(approve_once(&svc).await["status"], "approved");
    // With limits active, a revision that changes them is refused too.
    save_plan(dir.path(), OPERATOR, vec![line()], now() + 2);
    svc.propose_global_core(looser()).await.unwrap();
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("change your rules"), "{}", e.message);
}

/// Before the first Safe exists, chat may show the combined
/// approval but not answer it; the owner page does.
#[tokio::test]
async fn first_setup_is_answered_on_the_owner_page_only() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service_with(dir.path(), &[]).await;
    ready(&svc, dir.path(), OPERATOR);
    record_inputs(dir.path(), "base", &[owner().address()]);
    let predicted = Address::repeat_byte(0xb1);
    save_plan(
        dir.path(),
        OPERATOR,
        vec![line_for("base", 8453, predicted)],
        now(),
    );
    // Before the setup plan fixes the new Safe's currency,
    // the two signatures are used (nothing drafted).
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("currency"), "{}", e.message);
    record_plan(dir.path(), "base");
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    assert_eq!(asked["answer_on"], "owner_page");
    assert_eq!(asked["limits_currency"], "usd-reference");
    assert!(
        asked["message_to_sign"]
            .as_str()
            .unwrap()
            .contains("counted in US dollars")
    );
    assert!(asked.get("signing_link").is_none());
    assert!(
        asked["next"]
            .as_str()
            .unwrap()
            .contains("open_owner_wizard")
    );
    let message = asked["message_to_sign"].as_str().unwrap();
    assert!(
        message.contains("Base (8453, not created yet)"),
        "{message}"
    );
    // The new Safe's wallets and threshold are shown.
    let safe = &asked["check_code_parts"]["safes"][0];
    assert_eq!(safe["owners"], json!([owner().address().to_checksum(None)]));
    assert_eq!(safe["threshold"], 1);
    let confirm = asked["confirm"].as_str().unwrap();
    let o = sign(&owner(), message).await;
    let e = svc
        .submit_setup_approval(CHAT, confirm, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_page_needed");
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
    // The page goes on to verify; offline, Orbit's reference connection
    // can't confirm the Safe's factory, so it refuses and writes nothing.
    let page = svc.present_setup_approval(PAGE).await.unwrap();
    assert!(page.get("signing_link").is_none());
    let o = sign(&owner(), page["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .submit_setup_approval(PAGE, page["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owners_unreadable");
    assert!(!limits_active(&svc));
}

/// The text the owner signs names every approval key the first Safe is created with, and the
/// check code binds them. Setup answers changed after the owner was asked (a key added, say) no
/// longer fit the question: the answer is refused, nothing is written, and a fresh question names
/// the keys recorded now. An approval asked before the keys were part of the text is refused the
/// same way (its check code is not today's), so it is asked again once.
#[tokio::test]
async fn the_signed_text_names_the_approval_keys_and_a_changed_set_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service_with(dir.path(), &[]).await;
    ready(&svc, dir.path(), OPERATOR);
    record_inputs(dir.path(), "base", &[owner().address()]);
    record_plan(dir.path(), "base");
    let predicted = Address::repeat_byte(0xb1);
    save_plan(
        dir.path(),
        OPERATOR,
        vec![line_for("base", 8453, predicted)],
        now(),
    );
    let asked = svc.present_setup_approval(PAGE).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let mine = owner().address().to_checksum(None);
    let extra = stranger().address().to_checksum(None);
    assert!(
        message.contains(&format!(
            "Base (8453, not created yet), approved by 1 key: {mine}\n"
        )),
        "{message}"
    );
    assert!(!message.contains(&extra));
    assert!(message.lines().count() <= sa::MAX_LINES);
    let code_before = asked["check_code_parts"]["check_code"].clone();

    // A key is added to the recorded answers after the owner was asked.
    record_inputs(
        dir.path(),
        "base",
        &[owner().address(), stranger().address()],
    );
    let o = sign(&owner(), &message).await;
    let e = svc
        .submit_setup_approval(PAGE, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed", "{}", e.message);
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);

    // Asked again, the text and the check code name both keys.
    let again = svc.present_setup_approval(PAGE).await.unwrap();
    let message = again["message_to_sign"].as_str().unwrap();
    assert!(
        message.contains(&format!(
            "Base (8453, not created yet), approved by 1 of 2 keys: {mine}, {extra}\n"
        )),
        "{message}"
    );
    assert_ne!(again["check_code_parts"]["check_code"], code_before);
    assert_eq!(
        again["check_code_parts"]["safes"][0]["owners"],
        json!([mine, extra])
    );
}

/// A Safe that exists is named with the keys of Orbit's stored owner record, read again at every
/// check: a record changed after the owner was asked no longer fits (`confirmation_changed`), and
/// asked again, the text and the check code name the new keys.
#[tokio::test]
async fn a_created_safe_is_signed_with_its_recorded_keys_and_a_changed_record_is_asked_again() {
    use crate::onboard::owner_pin::{self, OwnerPin, PinSource};
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let mine = owner().address().to_checksum(None);
    assert!(
        message.contains(&format!("Base (8453), approved by 1 key: {mine}\n")),
        "{message}"
    );
    let code_before = asked["check_code_parts"]["check_code"].clone();

    // The record now names a second key.
    std::fs::remove_file(owner_pin::path(dir.path(), 8453, NORTH)).unwrap();
    let pin = OwnerPin::new(
        8453,
        NORTH,
        &[owner().address(), stranger().address()],
        1,
        PinSource::Reference,
    )
    .unwrap();
    owner_pin::save_first(dir.path(), "base", &pin).unwrap();
    let o = sign(&owner(), &message).await;
    let e = svc
        .submit_setup_approval(CHAT, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed", "{}", e.message);
    assert!(!limits_active(&svc));

    let again = svc.present_setup_approval(CHAT).await.unwrap();
    let message = again["message_to_sign"].as_str().unwrap();
    let keys = pin
        .owners
        .iter()
        .map(|a| a.to_checksum(None))
        .collect::<Vec<_>>();
    assert!(
        message.contains(&format!(
            "Base (8453), approved by 1 of 2 keys: {}\n",
            keys.join(", ")
        )),
        "{message}"
    );
    assert_ne!(again["check_code_parts"]["check_code"], code_before);
    assert_eq!(again["check_code_parts"]["safes"][0]["owners"], json!(keys));
}

/// A Safe that exists without an owner record is named without keys, exactly as before: no
/// refusal, no other read.
#[tokio::test]
async fn a_created_safe_without_a_record_is_named_without_keys() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    std::fs::remove_file(crate::onboard::owner_pin::path(dir.path(), 8453, NORTH)).unwrap();
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap();
    assert_eq!(
        message.lines().nth(1).unwrap(),
        format!("Safe {} on Base (8453)", NORTH.to_checksum(None))
    );
    assert!(!message.contains("approved by"), "{message}");
    let safe = &asked["check_code_parts"]["safes"][0];
    assert!(safe.get("owners").is_none() && safe.get("threshold").is_none());
}

/// The new Safe must be created with exactly the
/// existing Safe's on-chain wallets and threshold.
#[tokio::test]
async fn a_new_safe_with_other_wallets_than_the_existing_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    let predicted = Address::repeat_byte(0xb9);
    save_plan(
        dir.path(),
        OPERATOR,
        vec![line(), line_for("hyperevm", 999, predicted)],
        now() + 1,
    );
    record_plan(dir.path(), "hyperevm");
    record_inputs(
        dir.path(),
        "hyperevm",
        &[owner().address(), stranger().address()],
    );
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "predicted_safe_owners_differ");
    // Refused before anything was drafted.
    assert!(svc.pending_limits_proposals().unwrap().is_empty());
}

/// Add-network: with limits signed, the combined question drafts the
/// carry-over (rules unchanged, the new Safe added at its predicted address)
/// and says so. Offline, the Safe's factory can't be confirmed on Orbit's
/// reference connection, so the answer refuses and nothing is written.
#[tokio::test]
async fn add_network_drafts_the_carry_over_with_the_safe_not_created_yet() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    let version = svc
        .pipeline()
        .mandates
        .active_global()
        .unwrap()
        .mandate
        .version;
    let predicted = Address::repeat_byte(0xb9);
    save_plan(
        dir.path(),
        OPERATOR,
        vec![line(), line_for("hyperevm", 999, predicted)],
        now() + 1,
    );
    record_plan(dir.path(), "hyperevm");
    record_inputs(dir.path(), "hyperevm", &[owner().address()]);
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    assert!(
        message.contains("HyperEVM (999, not created yet)"),
        "{message}"
    );
    let head = format!(
        "Limits v{}: unchanged, adding your HyperEVM Safe, counted in US dollars",
        version + 1
    );
    assert_eq!(asked["limits_change"], json!(head));
    assert!(
        message.contains(&format!("{head}; a Safe not created yet")),
        "{message}"
    );
    let safes = asked["check_code_parts"]["safes"].as_array().unwrap();
    assert!(safes.iter().any(|s| s["not_created_yet"] == true
        && s["address"] == json!(predicted.to_checksum(None))
        && s["owners"] == json!([owner().address().to_checksum(None)])));
    let doc = crate::policy::global::parse_global(
        &svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .get_proposal(asked["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap()
            .mandate_toml,
    )
    .unwrap();
    let scope = doc.overlay_scope.unwrap();
    assert_eq!(scope.version, 2);
    assert!(scope.safes["hyperevm-safe"].predicted);
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let o = sign(&owner(), &message).await;
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owners_unreadable");
    assert_eq!(
        svc.pipeline()
            .mandates
            .active_global()
            .unwrap()
            .mandate
            .version,
        version
    );
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
}

/// Too long is known before anything is drafted, and says the
/// two steps that fit the state now.
#[tokio::test]
async fn too_long_drafts_nothing_and_points_to_the_steps_that_work_now() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    // Three networks at three different addresses: 3 + 3 + 3 > 8 lines.
    save_plan(
        dir.path(),
        OPERATOR,
        vec![
            line(),
            line_for("hyperevm", 999, Address::repeat_byte(0xb9)),
            line_for("mainnet", 1, Address::repeat_byte(0xc1)),
        ],
        now() + 1,
    );
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_too_long");
    assert!(e.message.contains("Nothing was changed."));
    let next = e.data.as_ref().unwrap()["next"].as_str().unwrap();
    assert!(next.contains("present_funding_plan_for_signing"), "{next}");
    assert!(
        svc.pending_limits_proposals().unwrap().is_empty(),
        "nothing drafted"
    );
}

/// A stale proposal (replaced after the question) refuses both halves.
#[tokio::test]
async fn a_stale_proposal_refuses_both_halves() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    // The drafted proposal is replaced by a fresh draft after the question.
    let pending = svc.pending_limits_proposals().unwrap();
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .reject_proposal(&pending[0].id, now())
        .unwrap();
    assert_eq!(svc.draft_setup_limits(&[]).await["generated"], true);
    let o = sign(&owner(), &message).await;
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap_err();
    // Not the proposal asked about, and not one this approval drafted.
    assert_eq!(code(&e), "combined_not_available");
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
}

/// A plan that changed since the question refuses both halves.
#[tokio::test]
async fn a_changed_plan_refuses_both_halves() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    save_plan(dir.path(), OPERATOR, vec![line()], now() + 5);
    let o = sign(&owner(), &message).await;
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed");
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
}

/// A valid signature whose plan
/// half fails (the plan is for another agent wallet now) writes nothing,
/// and the question is not used up: once the cause is gone, the same
/// signature goes through.
#[tokio::test]
async fn a_failing_plan_half_writes_nothing_and_keeps_the_question() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    svc.pipeline_handle().write().unwrap().operator = Some(Address::repeat_byte(0x0b));
    let e = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed");
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    let out = svc
        .submit_setup_approval(CHAT, &confirm, &o, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "approved");
}

/// One signature must come from a wallet that controls
/// every Safe the limits cover; one that controls only some writes nothing.
#[tokio::test]
async fn a_signer_who_doesnt_control_every_safe_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let south = Address::repeat_byte(0xa2);
    let (svc, stub) = signed_service_stub(
        dir.path(),
        &[
            ("north", NORTH, vec![owner().address()]),
            ("south", south, vec![stranger().address()]),
        ],
    )
    .await;
    set_currency(&stub, NORTH_MODULE, Address::ZERO);
    set_currency(&stub, SOUTH_MODULE, Address::ZERO);
    ready(&svc, dir.path(), OPERATOR);
    record_inputs(dir.path(), "base", &[owner().address()]);
    save_plan(dir.path(), OPERATOR, vec![line()], now());
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap();
    assert!(message.contains(&south.to_checksum(None)), "{message}");
    let o = sign(&owner(), message).await;
    let e = svc
        .submit_setup_approval(CHAT, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "signer_not_owner_of_every_safe");
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
}

/// The combined signature is not the limits'
/// own or the plan's own, in every direction.
#[tokio::test]
async fn no_signature_crosses_between_the_combined_and_the_single_steps() {
    use crate::tools::write_tools::{PresentMandateForSigningArgs, SubmitMandateSignatureArgs};
    use rmcp::handler::server::wrapper::Parameters;
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let combined = asked["message_to_sign"].as_str().unwrap().to_string();
    let combined_sig = sign(&owner(), &combined).await;
    // The plan's own pair, with the combined signature.
    let plan_asked = crate::tools::owner_chat_steps_tests::body(
        &svc.present_funding_plan_signing().await.unwrap(),
    );
    let plan_text = plan_asked["message_to_sign"].as_str().unwrap().to_string();
    let e = svc
        .submit_funding_plan_signing(plan_asked["confirm"].as_str().unwrap(), &combined_sig, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");
    // The limits' own pair, with the combined signature.
    let shown = crate::tools::owner_chat_steps_tests::body(
        &svc.present_mandate_for_signing(Parameters(PresentMandateForSigningArgs {
            decline: None,
            proposal_id: Some(asked["proposal_id"].as_str().unwrap().into()),
        }))
        .await
        .unwrap(),
    );
    let limits_text = shown["message_to_sign"].as_str().unwrap().to_string();
    assert!(
        svc.submit_mandate_signature(Parameters(SubmitMandateSignatureArgs {
            presentation_id: shown["presentation_id"].as_str().unwrap().into(),
            signature: combined_sig.clone(),
            signer_address: None,
        }))
        .await
        .is_err()
    );
    assert!(!limits_active(&svc));
    // And the single signatures on the combined pair.
    for single in [&plan_text, &limits_text] {
        let s = sign(&owner(), single).await;
        let e = svc
            .submit_setup_approval(CHAT, &confirm, &s, None)
            .await
            .unwrap_err();
        assert_eq!(code(&e), "owner_signature_invalid");
    }
    assert!(!limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
}

/// A wallet Orbit keeps here never counts, even where it owns the Safe.
#[tokio::test]
async fn a_wallet_orbit_keeps_never_counts() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    svc.set_test_operator(Some(owner().address()));
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .submit_setup_approval(CHAT, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "operator_signature");
    assert!(!limits_active(&svc));
}

/// Crash between the halves: the limits are committed (journalled); the
/// plan stays waiting and is offered on its own. Activation rebuilds the
/// text from its parts and refuses parts for another proposal.
#[tokio::test]
async fn after_a_crash_between_the_halves_the_plan_waits_for_its_own_signature() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let o = sign(&owner(), &message).await;
    let raw = crate::onboard::paste::parse_pasted_signature(&o).unwrap();
    let combined = svc
        .setup_approval_now()
        .unwrap()
        .with_denomination("usd-reference".into());
    let signed = combined.signed(&nonce_of(&message));
    assert_eq!(signed.text().unwrap(), message);
    let held = svc.held_here().unwrap();
    let mut other = signed.clone();
    other.parts.proposal_id = "gp_other".into();
    assert!(
        crate::owner::activate_g1_presigned(
            &svc.pipeline(),
            &combined.proposal,
            &other,
            &raw.0,
            None,
            &held,
            None,
            "usd-reference",
        )
        .await
        .is_err()
    );
    // Half (a) alone, as if the process stopped before (b).
    let limits = crate::owner::activate_g1_presigned(
        &svc.pipeline(),
        &combined.proposal,
        &signed,
        &raw.0,
        None,
        &held,
        None,
        "usd-reference",
    )
    .await
    .unwrap_or_else(|_| panic!("the limits half commits"));
    assert_eq!(limits["approved"], true);
    assert!(limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::AwaitingApproval);
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(svc.present_funding_plan_signing().await.is_ok());
}

/// The plan lapsing between the halves: the limits stay active and the
/// answer says to sign the plan alone.
#[test]
fn a_plan_that_lapsed_between_the_halves_leaves_the_limits_and_says_so() {
    let v = after_both_halves(
        owner().address(),
        json!({"approved": true}),
        Err(fp::EXPIRED.to_string()),
        false,
    );
    assert_eq!(v["status"], "limits_active_plan_not_approved");
    let said = v["owner_sentence"].as_str().unwrap();
    assert!(said.starts_with("Your limits are active."), "{said}");
    assert!(
        said.ends_with("Sign the spending plan on its own to continue."),
        "{said}"
    );
    assert_eq!(v["next"]["tool"], "present_funding_plan_for_signing");
}

/// The same lapse in a FIRST setup (no Safe yet): the plan's own signed
/// step refuses from chat, so the answer sends the plan to the owner page,
/// and the owner's words name no tool.
#[test]
fn a_plan_that_lapsed_in_first_setup_goes_to_the_owner_page() {
    let v = after_both_halves(
        owner().address(),
        json!({"approved": true}),
        Err(fp::EXPIRED.to_string()),
        true,
    );
    assert_eq!(v["status"], "limits_active_plan_not_approved");
    let said = v["owner_sentence"].as_str().unwrap();
    assert!(said.starts_with("Your limits are active."), "{said}");
    assert!(
        said.ends_with("Approve the spending plan on its own on your owner page to continue."),
        "{said}"
    );
    assert!(!said.contains('_'), "no tool named: {said}");
    assert_eq!(v["next"]["tool"], "open_owner_wizard");
}

/// A plan approval that failed for a technical reason (here a
/// key or file error) shows the owner a plain sentence, never the detail.
#[test]
fn a_technical_plan_failure_shows_the_owner_plain_words() {
    for first_setup in [true, false] {
        let v = after_both_halves(
            owner().address(),
            json!({"approved": true}),
            Err(
                "funding_plan_approval_key: io error: /state/keys/plan.key: permission denied"
                    .into(),
            ),
            first_setup,
        );
        assert_eq!(v["status"], "limits_active_plan_not_approved");
        let said = v["owner_sentence"].as_str().unwrap();
        assert!(
            said.starts_with(
                "Your limits are active. The spending plan wasn't approved: \
                 Orbit couldn't approve it just now. Try again in a moment."
            ),
            "{said}"
        );
        for technical in ["_", "/", "io error", "permission"] {
            assert!(!said.contains(technical), "{technical:?} in {said}");
        }
    }
    // The plan's own owner words pass through unchanged.
    let v = after_both_halves(
        owner().address(),
        json!({"approved": true}),
        Err(fp::CHANGED.to_string()),
        true,
    );
    assert!(
        v["owner_sentence"].as_str().unwrap().contains(fp::CHANGED),
        "{v}"
    );
}

/// A Safe not created yet whose setup wallets can't be read refuses (fail
/// closed), never passes.
#[tokio::test]
async fn unreadable_setup_inputs_refuse_a_safe_not_created_yet() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    ready(&svc, dir.path(), OPERATOR);
    let r = crate::onboard::setup_approval::verify_predicted_signer(
        &svc.pipeline(),
        "hyperevm",
        999,
        Address::repeat_byte(0x77),
        "x",
        &[0u8; 65],
        None,
        None,
    )
    .await;
    assert_eq!(
        r,
        Err(crate::onboard::setup_approval::SETUP_INPUTS_UNREADABLE)
    );
}

/// The currency is read once, on Orbit's reference
/// connection, when the question is asked; bound into it and named in the
/// signed text; recorded at the answer exactly as bound, even if a later
/// read would say otherwise.
#[tokio::test]
async fn the_bound_currency_is_recorded_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _, stub) = setup_stub(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    assert!(
        asked["message_to_sign"]
            .as_str()
            .unwrap()
            .contains("counted in US dollars")
    );
    // The module now answers another currency: not read again.
    set_currency(&stub, NORTH_MODULE, Address::repeat_byte(0x55));
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let out = svc
        .submit_setup_approval(CHAT, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "approved");
    let records: Vec<_> = std::fs::read_dir(dir.path().join("mandates/setup-approval-currency"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let [record] = records.as_slice() else {
        panic!("one record per activation: {records:?}");
    };
    let recorded: Value = serde_json::from_slice(&std::fs::read(record).unwrap()).unwrap();
    assert_eq!(recorded["denomination"], "usd-reference");
    assert_eq!(recorded["version"], 1);
    let proposal_keccak = keccak256(
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .get_proposal(asked["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap()
            .mandate_toml
            .as_bytes(),
    );
    assert_eq!(
        recorded["mandate_keccak"],
        json!(format!("{proposal_keccak:#x}"))
    );
    let g = svc.pipeline().mandates.active_global().unwrap();
    assert_eq!(
        recorded["activation_keccak"],
        json!(g.mandate.activation_keccak)
    );
    assert!(crate::onboard::setup_approval::currency_covers(
        dir.path(),
        &g,
        "usd-reference"
    ));
}

/// The currency record is part of the activation commit. A
/// refused activation (here: the plan's proposal superseded after the
/// question was asked) leaves no record and no staged file.
#[tokio::test]
async fn a_refused_activation_leaves_no_currency_record() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let o = sign(&owner(), &message).await;
    let raw = crate::onboard::paste::parse_pasted_signature(&o).unwrap();
    let combined = svc
        .setup_approval_now()
        .unwrap()
        .with_denomination("usd-reference".into());
    let signed = combined.signed(&nonce_of(&message));
    let held = svc.held_here().unwrap();
    // The proposal is no longer pending when activation runs.
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .reject_proposal(&combined.proposal.id, now())
        .unwrap();
    assert!(
        crate::owner::activate_g1_presigned(
            &svc.pipeline(),
            &combined.proposal,
            &signed,
            &raw.0,
            None,
            &held,
            None,
            "usd-reference",
        )
        .await
        .is_err()
    );
    assert!(!limits_active(&svc));
    let dir_records = dir.path().join("mandates/setup-approval-currency");
    assert!(
        !dir_records.exists() || std::fs::read_dir(&dir_records).unwrap().count() == 0,
        "a refused activation left a currency record"
    );
}

/// With a Safe that exists, a currency Orbit can't read refuses: it is
/// never recorded as unknown.
#[tokio::test]
async fn an_unreadable_currency_with_safes_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, stub) =
        signed_service_stub(dir.path(), &[("north", NORTH, vec![owner().address()])]).await;
    let _ = &stub;
    ready(&svc, dir.path(), OPERATOR);
    record_inputs(dir.path(), "base", &[owner().address()]);
    save_plan(dir.path(), OPERATOR, vec![line()], now());
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "limits_currency_unreadable");
    assert!(!dir.path().join("mandates/setup-approval-currency").exists());
    // Two Safes counting in different currencies: signed on their own.
    let dir = tempfile::tempdir().unwrap();
    let south = Address::repeat_byte(0xa2);
    let (svc, stub) = signed_service_stub(
        dir.path(),
        &[
            ("north", NORTH, vec![owner().address()]),
            ("south", south, vec![owner().address()]),
        ],
    )
    .await;
    set_currency(&stub, NORTH_MODULE, Address::ZERO);
    set_currency(&stub, SOUTH_MODULE, Address::repeat_byte(0x55));
    ready(&svc, dir.path(), OPERATOR);
    record_inputs(dir.path(), "base", &[owner().address()]);
    save_plan(dir.path(), OPERATOR, vec![line()], now());
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("different currencies"), "{}", e.message);
}

/// A new Safe whose planned currency (the oracle's US-dollar
/// reference) differs from a fleet counting in another token can't ride on
/// the combined signature; the pinned dollar equivalence lets a USDC fleet.
#[tokio::test]
async fn a_new_safe_must_plan_the_fleets_currency() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _, stub) = setup_stub(dir.path()).await;
    // The fleet counts in USDC: equivalent to the planned dollar reference.
    set_currency(
        &stub,
        NORTH_MODULE,
        crate::chain::assets::usdc_for(8453).unwrap(),
    );
    approve_once(&svc).await;
    save_plan(
        dir.path(),
        OPERATOR,
        vec![
            line(),
            line_for("hyperevm", 999, Address::repeat_byte(0xb9)),
        ],
        now() + 1,
    );
    record_plan(dir.path(), "hyperevm");
    record_inputs(dir.path(), "hyperevm", &[owner().address()]);
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    assert_eq!(asked["limits_currency"], "usdc");
    // The fleet counts in another token: refused, signed on their own.
    set_currency(&stub, NORTH_MODULE, Address::repeat_byte(0x55));
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("different currencies"), "{}", e.message);
}

/// Boot establishes the active view, so a
/// Safe signed before it existed and configured at its signed identity when
/// Orbit starts is recorded as created with no reload or activation. Once
/// it leaves config it reads as a removed Safe, never as one not created
/// yet (fail closed).
#[tokio::test]
async fn boot_records_a_configured_predicted_safe_and_removal_keeps_it_counted() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service_with(dir.path(), &[("north", NORTH, vec![owner().address()])]).await;
    let settings = svc.settings();
    let mut doc = crate::policy::global::parse_global(
        "[mandate]\nschema = \"g1\"\nversion = 3\nsafes = [\"north\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
    )
    .unwrap();
    let binding = crate::policy::overlay_scope::SafeBinding {
        chain: "base".into(),
        chain_id: 8453,
        safe: NORTH,
        predicted: true,
    };
    doc.overlay_scope = Some(crate::policy::overlay_scope::OverlayScope {
        version: crate::policy::overlay_scope::PREDICTED_SCOPE_VERSION,
        safes: [("north".to_string(), binding.clone())].into(),
        pending: Default::default(),
    });
    let path = crate::policy::registry::default_global_mandate_path_in(&settings.state_dir());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, toml::to_string_pretty(&doc).unwrap()).unwrap();
    let state = settings.state_dir();
    assert!(!crate::policy::overlay_scope::predicted_ever_created(
        &state, &binding
    ));
    // Boot.
    let _booted = Service::new(settings.clone()).await.unwrap();
    assert!(crate::policy::overlay_scope::predicted_ever_created(
        &state, &binding
    ));
    // Removed from config: still counted, as a removed Safe.
    let mut gone = settings.clone();
    gone.machines.remove("north");
    let view = crate::policy::registry::canonical_view_in(&doc, &gone);
    assert_eq!(view.mandate.safes, ["north"]);
    assert!(view.overlay_scope.as_ref().unwrap().pending.is_empty());
}

/// "your first limits" only on a true first setup. After a
/// rollback, or with signed limits on disk that can't be loaded, the
/// combined path is refused before anything is drafted.
#[tokio::test]
async fn first_limits_only_when_no_limits_were_ever_signed() {
    let pending = |svc: &Service| svc.pending_limits_proposals().unwrap().len();
    // Rolled back.
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    svc.pipeline().mandates.deactivate_global().unwrap();
    assert!(!limits_active(&svc));
    save_plan(dir.path(), OPERATOR, vec![line()], now() + 1);
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("aren't in force"), "{}", e.message);
    assert_eq!(pending(&svc), 0, "nothing drafted");
    // Signed limits that can't be loaded.
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    save_plan(dir.path(), OPERATOR, vec![line()], now() + 1);
    // Signed limits on disk that can't be loaded (a restart reads them).
    let path = svc.pipeline().mandates.global_mandate_path().to_path_buf();
    std::fs::write(&path, "not limits").unwrap();
    let settings = svc.settings();
    svc.pipeline_handle().write().unwrap().mandates =
        std::sync::Arc::new(crate::policy::MandateRegistry::new(&settings));
    assert!(!limits_active(&svc));
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("aren't in force"), "{}", e.message);
    assert_eq!(pending(&svc), 0, "nothing drafted");
}

/// A carry-over keeps every Safe where it is. Moving a Safe
/// not created yet to another address is a change, never "unchanged".
#[tokio::test]
async fn moving_a_safe_not_created_yet_is_never_a_carry_over() {
    use crate::policy::overlay_scope::SafeBinding;
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    let raw = std::fs::read_to_string(svc.pipeline().mandates.global_mandate_path()).unwrap();
    let mut active = crate::policy::global::parse_global(&raw).unwrap();
    let at = |chain: &str, chain_id: u64, safe: Address| SafeBinding {
        chain: chain.into(),
        chain_id,
        safe,
        predicted: true,
    };
    let a = Address::repeat_byte(0xa9);
    let with = |m: &mut crate::policy::global::GlobalMandate, name: &str, b: SafeBinding| {
        m.mandate.safes.push(name.into());
        let scope = m.overlay_scope.as_mut().unwrap();
        scope.version = crate::policy::overlay_scope::PREDICTED_SCOPE_VERSION;
        scope.safes.insert(name.into(), b);
    };
    with(&mut active, "hyperevm-safe", at("hyperevm", 999, a));
    active.mandate.version += 1;
    svc.pipeline().mandates.activate_global(&active).unwrap();
    let pending = svc
        .pipeline()
        .mandates
        .active_global()
        .unwrap()
        .overlay_scope
        .unwrap()
        .pending;
    assert!(pending.contains_key("hyperevm-safe"));
    let proposal = crate::indexer::MandateProposal {
        id: "gp_x".into(),
        machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
        mandate_toml: String::new(),
        diff_json: String::new(),
        created_unix: now(),
        expires_unix: now() + 60,
        status: "pending".into(),
    };
    // Adding Arbitrum, HyperEVM kept where it was signed: a carry-over.
    let mut kept = active.clone();
    kept.mandate.version += 1;
    with(&mut kept, "arbitrum-safe", at("arbitrum", 42161, a));
    assert!(svc.limits_head(&proposal, &kept).is_ok());
    // The same, with HyperEVM moved to another address: a change.
    let mut moved = kept.clone();
    moved
        .overlay_scope
        .as_mut()
        .unwrap()
        .safes
        .get_mut("hyperevm-safe")
        .unwrap()
        .safe = Address::repeat_byte(0xb7);
    let e = svc.limits_head(&proposal, &moved).unwrap_err();
    assert_eq!(e.code, "combined_not_available");
    assert!(e.message.contains("change your rules"), "{}", e.message);
    // Or no longer marked as not created yet.
    let mut unmarked = kept.clone();
    unmarked
        .overlay_scope
        .as_mut()
        .unwrap()
        .safes
        .get_mut("hyperevm-safe")
        .unwrap()
        .predicted = false;
    assert!(svc.limits_head(&proposal, &unmarked).is_err());
}

/// Add-network before the new network's setup plan fixes its
/// currency refuses before anything is drafted: "Nothing was changed" is
/// true, and no limits proposal waits to be activated later. A draft made
/// in a call that then refuses is withdrawn.
#[tokio::test]
async fn a_refusal_leaves_no_limits_draft_behind() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    save_plan(
        dir.path(),
        OPERATOR,
        vec![
            line(),
            line_for("hyperevm", 999, Address::repeat_byte(0xb9)),
        ],
        now() + 1,
    );
    record_inputs(dir.path(), "hyperevm", &[owner().address()]);
    let e = svc.present_setup_approval(CHAT).await.unwrap_err();
    assert_eq!(code(&e), "combined_not_available");
    assert!(e.message.contains("currency"), "{}", e.message);
    assert!(e.message.contains("Nothing was changed"), "{}", e.message);
    assert!(svc.pending_limits_proposals().unwrap().is_empty());
    // The withdrawal itself: a draft made here is removed with its record.
    let predicted = vec![(
        "hyperevm-safe".to_string(),
        crate::policy::overlay_scope::SafeBinding {
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: Address::repeat_byte(0xb9),
            predicted: true,
        },
    )];
    let drafted = svc.draft_setup_limits(&predicted).await;
    let id = drafted["proposal_id"].as_str().unwrap().to_string();
    record_drafted(
        dir.path(),
        &Drafted {
            proposal_id: id.clone(),
            mandate_keccak: "0x00".into(),
        },
    )
    .unwrap();
    assert_eq!(svc.pending_limits_proposals().unwrap().len(), 1);
    svc.withdraw_draft(&id);
    assert!(svc.pending_limits_proposals().unwrap().is_empty());
    assert!(!drafted_path(dir.path()).exists());
    assert!(
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .get_proposal(&id)
            .unwrap()
            .is_none()
    );
}

/// Limits signed on their own (two signatures) for a fleet
/// with a Safe signed before it existed, now created, record the currency
/// as the combined path does, so that Safe isn't left to exits only.
#[tokio::test]
async fn the_two_signature_path_records_the_currency_for_a_safe_signed_before_it_existed() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    let raw = std::fs::read_to_string(svc.pipeline().mandates.global_mandate_path()).unwrap();
    let mut doc = crate::policy::global::parse_global(&raw).unwrap();
    doc.mandate.version += 1;
    doc.mandate.activated_at = None;
    doc.mandate.activated_by = None;
    doc.mandate.activation_keccak = None;
    doc.mandate.caps_unvalidated = None;
    let scope = doc.overlay_scope.as_mut().unwrap();
    scope.version = crate::policy::overlay_scope::PREDICTED_SCOPE_VERSION;
    scope.safes.get_mut("north").unwrap().predicted = true;
    let ctx = svc.pipeline();
    let p = crate::indexer::MandateProposal {
        id: "gp_two_signatures".into(),
        machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
        mandate_toml: toml::to_string_pretty(&doc).unwrap(),
        diff_json: "{}".into(),
        created_unix: now(),
        expires_unix: now() + 600,
        status: "pending".into(),
    };
    ctx.indexer
        .lock()
        .unwrap()
        .insert_scoped_proposal(
            &p,
            "agent_mcp",
            &crate::owner::proposal_records::scope_for_names(&ctx, &["north".to_string()])
                .to_string(),
        )
        .unwrap();
    let message = crate::owner::message_for_proposal(&p).unwrap();
    let o = sign(&owner(), &message).await;
    let raw_sig = crate::onboard::paste::parse_pasted_signature(&o).unwrap();
    let out = crate::owner::activate_g1_with_signature(&ctx, &p, &message, &raw_sig.0, None)
        .await
        .unwrap_or_else(|_| panic!("the limits activate"));
    assert_eq!(out["approved"], true);
    let active = svc.pipeline().mandates.active_global().unwrap();
    assert_eq!(active.mandate.version, doc.mandate.version);
    assert!(crate::onboard::setup_approval::currency_covers(
        dir.path(),
        &active,
        "usd-reference"
    ));
    assert!(!crate::onboard::setup_approval::currency_covers(
        dir.path(),
        &active,
        &format!("token:8453:{:#x}", Address::repeat_byte(0x55))
    ));
}

/// This install's receipt for the module it created for `safe` on Base.
fn record_module(dir: &std::path::Path, module: Address, safe: Address) {
    use crate::onboard::quick_setup as qs;
    let provider = crate::chain::module_factory::orbit_provider_for_chain(8453).unwrap();
    Store::new(dir.join("quick-setup"))
        .put(&Receipt {
            state: QuickSetupState::ModuleDeployed,
            chain: "base".into(),
            predicted: Some(module),
            actual: Some(module),
            detail: [
                (qs::MODULE_SAFE_KEY.to_string(), format!("{safe:?}")),
                (
                    qs::MODULE_SOURCE_KEY.to_string(),
                    crate::chain::module_factory::SOURCE_ORBIT_PROVIDER.to_string(),
                ),
                (
                    qs::MODULE_SOURCE_ADDRESS_KEY.to_string(),
                    format!("{provider:?}"),
                ),
                (qs::IN_OWNER_BATCH_KEY.to_string(), "true".to_string()),
            ]
            .into(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
}

fn recorded_scope(svc: &Service, id: &str) -> Value {
    let raw = svc
        .pipeline()
        .indexer
        .lock()
        .unwrap()
        .proposal_metadata(id)
        .unwrap()
        .unwrap()
        .1;
    serde_json::from_str(&raw).unwrap()
}

/// First setup with no Safe yet: the agent asks, and the limits are drafted
/// with the Safe recorded as unavailable. Answers the question and the proposal.
async fn asked_before_the_safe_exists(
    dir: &std::path::Path,
) -> (Value, crate::indexer::MandateProposal) {
    let before = signed_service_with(dir, &[]).await;
    ready(&before, dir, OPERATOR);
    record_inputs(dir, "base", &[owner().address()]);
    record_plan(dir, "base");
    save_plan(dir, OPERATOR, vec![line_for("base", 8453, NORTH)], now());
    let asked = before.present_setup_approval(CHAT).await.unwrap();
    assert!(
        asked["message_to_sign"]
            .as_str()
            .unwrap()
            .contains("Base (8453, not created yet)")
    );
    let id = asked["proposal_id"].as_str().unwrap();
    assert_eq!(
        recorded_scope(&before, id),
        json!([{"safe": "base-safe", "unavailable": true}])
    );
    let p = before
        .pipeline()
        .indexer
        .lock()
        .unwrap()
        .get_proposal(id)
        .unwrap()
        .unwrap();
    (asked, p)
}

/// The owner page then creates the Safe at exactly the predicted address,
/// with its module (Orbit's config now names both).
async fn created(dir: &std::path::Path) -> Service {
    let (svc, stub) =
        signed_service_stub(dir, &[("base-safe", NORTH, vec![owner().address()])]).await;
    set_currency(&stub, NORTH_MODULE, Address::ZERO);
    ready(&svc, dir, OPERATOR);
    svc
}

/// Asked before the Safe existed, signed after Orbit created it: the page's own
/// question is asked against the created Safe and the signature activates the
/// limits (it was refused with proposal_scope_changed). The question asked
/// before creation can't be used afterwards, and asking again changes nothing.
#[tokio::test]
async fn an_approval_asked_before_the_safe_existed_is_signed_after_it_was_created() {
    let dir = tempfile::tempdir().unwrap();
    let (before, p) = asked_before_the_safe_exists(dir.path()).await;
    record_module(dir.path(), NORTH_MODULE, NORTH);
    let svc = created(dir.path()).await;
    let current = crate::owner::proposal_records::scope_for_names(
        &svc.pipeline(),
        &["base-safe".to_string()],
    );

    // The text shown before creation no longer fits: refused, nothing written.
    let o = sign(&owner(), before["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .submit_setup_approval(PAGE, before["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_unknown", "{}", e.message);
    assert!(!limits_active(&svc));

    // The page asks its own question: the same proposal, now for the created Safe.
    let asked = svc.present_setup_approval(PAGE).await.unwrap();
    assert_eq!(asked["proposal_id"], json!(p.id));
    assert_eq!(
        asked["check_code_parts"]["safes"][0]["not_created_yet"],
        false
    );
    assert_eq!(recorded_scope(&svc, &p.id), current);
    // Asking again changes nothing and is not refused.
    let asked = svc.present_setup_approval(PAGE).await.unwrap();
    assert_eq!(asked["proposal_id"], json!(p.id));
    assert!(!crate::owner::proposal_records::refresh_created_scope(&svc.pipeline(), &p).unwrap());
    assert_eq!(recorded_scope(&svc, &p.id), current);

    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let out = svc
        .submit_setup_approval(PAGE, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap();
    assert_eq!(out["status"], "approved", "{out}");
    assert_eq!(out["limits"]["approved"], true);
    assert!(limits_active(&svc));
    assert_eq!(plan_status(dir.path()), Status::Active);
}

/// Only "created at exactly the signed identity, with the module this install
/// recorded creating for it" refreshes the scope. Any other difference keeps the
/// record and the scope check keeps refusing.
#[tokio::test]
async fn a_safe_that_is_not_the_predicted_one_keeps_the_scope_refused() {
    use crate::owner::proposal_records::{check_scope, refresh_created_scope};
    let dir = tempfile::tempdir().unwrap();
    let (_, p) = asked_before_the_safe_exists(dir.path()).await;
    let svc = created(dir.path()).await;
    let unavailable = json!([{"safe": "base-safe", "unavailable": true}]);
    let refused = |ctx: &crate::pipeline::PipelineCtx| {
        assert!(!refresh_created_scope(ctx, &p).unwrap());
        assert_eq!(recorded_scope(&svc, &p.id), unavailable);
        assert!(
            check_scope(ctx, &p)
                .unwrap_err()
                .to_string()
                .contains("proposal_scope_changed")
        );
    };
    let with = |f: &dyn Fn(&mut crate::settings::MachineConfig)| {
        let mut ctx = svc.pipeline();
        f(ctx.settings.machines.get_mut("base-safe").unwrap());
        ctx
    };
    // No module receipt at all.
    refused(&svc.pipeline());
    // A receipt for another Safe's module.
    record_module(dir.path(), NORTH_MODULE, Address::repeat_byte(0x77));
    refused(&svc.pipeline());
    record_module(dir.path(), NORTH_MODULE, NORTH);
    // Another address, another network, another module than the recorded one.
    refused(&with(&|m| m.safe = Address::repeat_byte(0x78)));
    refused(&with(&|m| m.chain = "arbitrum".into()));
    refused(&with(&|m| m.module = Address::repeat_byte(0x79)));
    // The genuine one refreshes; a known entry that changes afterwards is refused.
    assert!(refresh_created_scope(&svc.pipeline(), &p).unwrap());
    check_scope(&svc.pipeline(), &p).unwrap();
    let moved = with(&|m| m.safe = Address::repeat_byte(0x78));
    assert!(!refresh_created_scope(&moved, &p).unwrap());
    assert!(
        check_scope(&moved, &p)
            .unwrap_err()
            .to_string()
            .contains("proposal_scope_changed")
    );
    let other_module = with(&|m| m.module = Address::repeat_byte(0x79));
    assert!(!refresh_created_scope(&other_module, &p).unwrap());
    assert!(check_scope(&other_module, &p).is_err());
}

/// F3: limits signed on their own that name a Safe not created yet. Draft `north`'s next limits,
/// adding a HyperEVM Safe at its predicted address, as a pending proposal.
async fn limits_adding_a_predicted_hyperevm_safe(svc: &Service) -> crate::indexer::MandateProposal {
    let raw = std::fs::read_to_string(svc.pipeline().mandates.global_mandate_path()).unwrap();
    let mut doc = crate::policy::global::parse_global(&raw).unwrap();
    doc.mandate.version += 1;
    doc.mandate.activated_at = None;
    doc.mandate.activated_by = None;
    doc.mandate.activation_keccak = None;
    doc.mandate.caps_unvalidated = None;
    doc.mandate.safes.push("hyperevm-safe".into());
    let scope = doc.overlay_scope.as_mut().unwrap();
    scope.version = crate::policy::overlay_scope::PREDICTED_SCOPE_VERSION;
    scope.safes.insert(
        "hyperevm-safe".into(),
        crate::policy::overlay_scope::SafeBinding {
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: Address::repeat_byte(0xb9),
            predicted: true,
        },
    );
    let ctx = svc.pipeline();
    let p = crate::indexer::MandateProposal {
        id: "gp_connections".into(),
        machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
        mandate_toml: toml::to_string_pretty(&doc).unwrap(),
        diff_json: "{}".into(),
        created_unix: now(),
        expires_unix: now() + 600,
        status: "pending".into(),
    };
    ctx.indexer
        .lock()
        .unwrap()
        .insert_scoped_proposal(
            &p,
            "agent_mcp",
            &crate::owner::proposal_records::scope_for_names(
                &ctx,
                &["north".to_string(), "hyperevm-safe".to_string()],
            )
            .to_string(),
        )
        .unwrap();
    p
}

const HYPER_RPC: &str = "https://rpc.hyper.invalid/v1/secret-key-123";

fn with_hyperevm(ctx: &mut crate::pipeline::PipelineCtx, url: &str) {
    ctx.settings.rpc_urls.insert(
        "hyperevm".into(),
        crate::settings::Endpoints::One(url.into()),
    );
}

fn kept_for_arrival(dir: &std::path::Path) -> Value {
    std::fs::read(crate::connections_approved::path(dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .map(|v| v["signed"].clone())
        .unwrap_or(Value::Null)
}

/// F3: the limits text that names a Safe not created yet shows its network's connections (hosts
/// only, one line) and binds the exact list (`connections_keccak`). A list changed after the
/// owner was shown it (even to the same host) no longer fits: refused, nothing written.
#[tokio::test]
async fn limits_naming_a_safe_not_created_yet_show_and_bind_its_connections() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    let version = svc
        .pipeline()
        .mandates
        .active_global()
        .unwrap()
        .mandate
        .version;
    let p = limits_adding_a_predicted_hyperevm_safe(&svc).await;
    let mut ctx = svc.pipeline();
    with_hyperevm(&mut ctx, HYPER_RPC);
    let cx = crate::owner::LimitsTextCx::of(&ctx);
    let message = crate::owner::message_for_proposal_in(&p, Some(&cx)).unwrap();
    assert!(
        message.contains("Connections on HyperEVM: a private address at hyper.invalid\n"),
        "{message}"
    );
    assert!(message.contains("connections_keccak: 0x"), "{message}");
    assert!(!message.contains("secret-key-123"), "{message}");
    // Without the list (no connection for the network) the text has no such line.
    assert!(
        !crate::owner::message_for_proposal_in(
            &p,
            Some(&crate::owner::LimitsTextCx::of(&svc.pipeline()))
        )
        .unwrap()
        .contains("Connections on")
    );

    // The list changes on the token alone after the owner was shown it: same host, other key.
    let mut changed = ctx.clone();
    with_hyperevm(&mut changed, "https://rpc.hyper.invalid/v1/other-key");
    let o = sign(&owner(), &message).await;
    let raw_sig = crate::onboard::paste::parse_pasted_signature(&o).unwrap();
    let e = crate::owner::activate_g1_with_signature(&changed, &p, &message, &raw_sig.0, None)
        .await
        .expect_err("refused");
    let crate::owner::G1ActivationRefusal::Unprocessable(body) = e else {
        panic!("unprocessable")
    };
    assert_eq!(body["error"], "connections_changed", "{body}");
    assert_eq!(
        svc.pipeline()
            .mandates
            .active_global()
            .unwrap()
            .mandate
            .version,
        version
    );
    assert_eq!(kept_for_arrival(dir.path()), Value::Null);

    // The text built without the connections is refused the same way.
    let plain = crate::owner::message_for_proposal(&p).unwrap();
    let o = sign(&owner(), &plain).await;
    let raw_sig = crate::onboard::paste::parse_pasted_signature(&o).unwrap();
    let e = crate::owner::activate_g1_with_signature(&ctx, &p, &plain, &raw_sig.0, None)
        .await
        .expect_err("refused");
    let crate::owner::G1ActivationRefusal::Unprocessable(body) = e else {
        panic!("unprocessable")
    };
    assert_eq!(body["error"], "connections_changed", "{body}");

    // The text the owner was shown, unchanged, passes the connections check. (Limits signed on
    // their own can't name a Safe this computer doesn't run yet: refused next, as before.)
    let o = sign(&owner(), &message).await;
    let raw_sig = crate::onboard::paste::parse_pasted_signature(&o).unwrap();
    let e = crate::owner::activate_g1_with_signature(&ctx, &p, &message, &raw_sig.0, None)
        .await
        .expect_err("a Safe not run here");
    let (crate::owner::G1ActivationRefusal::Unprocessable(body)
    | crate::owner::G1ActivationRefusal::Forbidden(body)) = e;
    assert_eq!(body["error"], "safe_not_run_here", "{body}");
}

/// F3: the combined setup approval that adds a network whose Safe isn't created yet shows the
/// network's connections (hosts only) on the page and in chat, and binds the exact list in its
/// question: a list changed on the token alone after asking is refused and nothing is kept.
#[tokio::test]
async fn the_combined_approval_shows_the_new_networks_connections_and_binds_them() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    approve_once(&svc).await;
    let version = svc
        .pipeline()
        .mandates
        .active_global()
        .unwrap()
        .mandate
        .version;
    save_plan(
        dir.path(),
        OPERATOR,
        vec![
            line(),
            line_for("hyperevm", 999, Address::repeat_byte(0xb9)),
        ],
        now() + 1,
    );
    record_plan(dir.path(), "hyperevm");
    record_inputs(dir.path(), "hyperevm", &[owner().address()]);
    let set_list = |url: &str| {
        svc.inner.settings.write().unwrap().rpc_urls.insert(
            "hyperevm".into(),
            crate::settings::Endpoints::One(url.into()),
        );
        with_hyperevm(&mut svc.inner.pipeline.write().unwrap(), url);
    };
    set_list(HYPER_RPC);
    for surface in [CHAT, PAGE] {
        let asked = svc.present_setup_approval(surface).await.unwrap();
        let message = asked["message_to_sign"].as_str().unwrap();
        assert!(
            message.contains("\nConnections on HyperEVM: a private address at hyper.invalid\n"),
            "{message}"
        );
        assert!(!message.contains("secret-key-123"), "{message}");
        assert!(message.lines().count() <= sa::MAX_LINES);
        assert_eq!(
            asked["connections"]["shown"],
            json!([{"network": "HyperEVM", "chain_id": 999, "addresses": ["a private address at hyper.invalid"],
                    "line": "Connections on HyperEVM: a private address at hyper.invalid"}])
        );
        assert_eq!(asked["connections"]["not_shown"], json!([]));
        assert!(!asked.to_string().contains("secret-key-123"));
    }
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    set_list("https://rpc.hyper.invalid/v1/other-key");
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .submit_setup_approval(CHAT, asked["confirm"].as_str().unwrap(), &o, None)
        .await
        .unwrap_err();
    assert!(
        ["confirmation_unknown", "confirmation_changed"].contains(&code(&e).as_str()),
        "{}",
        e.message
    );
    assert_eq!(
        svc.pipeline()
            .mandates
            .active_global()
            .unwrap()
            .mandate
            .version,
        version
    );
    assert_eq!(kept_for_arrival(dir.path()), Value::Null);
}

/// F3 cap: the text never passes its line limit. Networks whose connections don't fit are named
/// `not_shown` (bound into the question) and wait for the owner's wallet once their Safe arrives.
#[tokio::test]
async fn connections_that_dont_fit_are_not_shown_and_bound_as_such() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    svc.present_setup_approval(CHAT).await.unwrap();
    let mut combined = svc.setup_approval_now().unwrap();
    let many: Vec<crate::connections_shown::Shown> = (0..sa::MAX_LINES as u64)
        .map(|i| crate::connections_shown::Shown {
            chain: format!("net{i}"),
            chain_id: 70_000 + i,
            network: format!("Network {i}"),
            urls: vec![format!("https://rpc{i}.invalid/key")],
            predicted: true,
        })
        .collect();
    combined.connections = many.clone();
    let (shown, not_shown) = combined.connections_split();
    assert!(!not_shown.is_empty(), "eight networks never fit");
    assert_eq!(shown.len() + not_shown.len(), many.len());
    let text = combined.signed("n").text().unwrap();
    assert!(text.lines().count() <= sa::MAX_LINES, "{text}");
    for s in &not_shown {
        assert!(!text.contains(&s.network), "{text}");
    }
    let binding = combined.binding();
    assert_eq!(
        binding["connections"]["not_shown"],
        json!(not_shown.iter().map(|s| s.chain_id).collect::<Vec<_>>())
    );
    // Dropping the networks not shown is another question.
    combined.connections.truncate(shown.len());
    assert_ne!(combined.binding()["connections"], binding["connections"]);
}

/// Show the limits, then put `sigs` in the page return for that show, as a
/// wake's collect leaves them. The reference the answers are kept under.
async fn limits_answered_on_the_page(svc: &Service, sigs: &[&str]) -> (String, String) {
    use crate::relay::client::Client;
    use crate::relay::fake::FakeRelay;
    use crate::relay::returns;
    use crate::tools::write_tools::{PresentMandateForSigningArgs, mandate_reference};
    use rmcp::handler::server::wrapper::Parameters;
    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let proposal_id = asked["proposal_id"].as_str().unwrap().to_string();
    let shown = crate::tools::owner_chat_steps_tests::body(
        &svc.present_mandate_for_signing(Parameters(PresentMandateForSigningArgs {
            decline: None,
            proposal_id: Some(proposal_id.clone()),
        }))
        .await
        .unwrap(),
    );
    let text = shown["message_to_sign"].as_str().unwrap().to_string();
    let reference = mandate_reference(&proposal_id, shown["presentation_id"].as_str().unwrap());
    let state = svc.settings().state_dir();
    let fake = FakeRelay::new(1_800_000_000);
    let s = returns::Setup::new(
        Client::new(fake.clone(), "https://relay.test", "https://curator.test").unwrap(),
        "dlk_test_only",
    );
    let link = "https://orbit.test/sign#v=1&kind=message&text=VGhpcyBpcyBhIHRlc3QgbWVzc2FnZSwgbG9uZ2VyIHRoYW4gMzIgYnl0ZXM";
    let full = returns::attach(
        Some(&s),
        &state,
        &reference,
        link,
        fake.now() + 3600,
        fake.now(),
    )
    .await;
    let frag = &full[full.find('#').unwrap()..];
    for (i, sig) in sigs.iter().enumerate() {
        let sig = if *sig == "owner" {
            sign(&owner(), &text).await
        } else {
            sign(&stranger(), &text).await
        };
        let body = returns::page_answer_body(&state, &reference, &sig);
        assert_eq!(fake.page_answer(frag, i as u32 + 1, &body), 201);
    }
    returns::collect(&s, &state, fake.now()).await.unwrap();
    (reference, text)
}

/// A limits signature that came back on the page activates them at the next
/// wake, without the agent; a refused one ahead of it does not stop it.
#[tokio::test]
async fn a_limits_signature_from_the_page_is_applied_at_wake() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let (reference, _) = limits_answered_on_the_page(&svc, &["stranger", "owner"]).await;
    let state = svc.settings().state_dir();
    assert_eq!(
        crate::relay::returns::waiting(&state, "proposal:").unwrap(),
        std::slice::from_ref(&reference)
    );
    let receipt = svc.apply_mandate_return(&state, &reference).await;
    assert_eq!(receipt, Some(crate::relay::client::Receipt::Received));
    assert!(limits_active(&svc));
}

/// Only refused signatures came back: nothing is activated, the answers are
/// dropped and the page hears why.
#[tokio::test]
async fn a_refused_limits_signature_from_the_page_is_reported_back() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = setup(dir.path()).await;
    let (reference, _) = limits_answered_on_the_page(&svc, &["stranger"]).await;
    let state = svc.settings().state_dir();
    let receipt = svc.apply_mandate_return(&state, &reference).await;
    assert_eq!(
        receipt,
        Some(crate::relay::client::Receipt::Refused(
            crate::tools::relay_wake::MANDATE_REFUSED.into()
        ))
    );
    assert!(!limits_active(&svc));
    assert!(
        crate::relay::returns::waiting(&state, "proposal:")
            .unwrap()
            .is_empty()
    );
}

/// A connected wallet Orbit can't confirm as the user's keeps the first limits from being signed:
/// they cover it, and nobody here controls it. Once it is out of Orbit, the draft that named it is
/// gone and the user signs for their own wallet.
#[tokio::test]
async fn the_first_limits_can_be_signed_once_an_unconfirmed_wallet_is_out() {
    // The Safe checked first is the first by name: the refusal differs, the way out doesn't.
    first_limits_beside("guest", "owner_signature_invalid").await;
    first_limits_beside("other", "signer_not_owner_of_every_safe").await;
}

async fn first_limits_beside(name: &str, refused_with: &str) {
    let dir = tempfile::tempdir().unwrap();
    let guest = Address::repeat_byte(0xa2);
    let (svc, stub) = signed_service_stub(
        dir.path(),
        &[
            ("north", NORTH, vec![owner().address()]),
            (name, guest, vec![stranger().address()]),
        ],
    )
    .await;
    set_currency(&stub, NORTH_MODULE, Address::ZERO);
    rpc::enable_module(&stub, guest, SOUTH_MODULE);
    crate::onboard::connected_safe::mark(dir.path(), 8453, guest, &[stranger().address()]).unwrap();
    let mut s = svc.settings();
    s.machines.get_mut(name).unwrap().rootfile = None;
    std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
    assert_eq!(svc.apply_refresh().await["config"], "reloaded");
    ready(&svc, dir.path(), OPERATOR);
    record_inputs(dir.path(), "base", &[owner().address()]);
    save_plan(dir.path(), OPERATOR, vec![line()], now());
    let keys =
        crate::held_addresses::HeldAddresses::collect(&svc.settings(), Some(OPERATOR)).unwrap();
    for key in keys.all() {
        use crate::chain::module::IMakinaXModule as M;
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let mut st = stub.lock().unwrap();
        for call in [
            M::isOperatorCall(key).abi_encode(),
            M::isGuardianCall { account: key }.abi_encode(),
        ] {
            st.calls.insert((SOUTH_MODULE, call), false.abi_encode());
        }
    }

    let asked = svc.present_setup_approval(CHAT).await.unwrap();
    let o = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let confirm = asked["confirm"].as_str().unwrap();
    let e = svc
        .submit_setup_approval(CHAT, confirm, &o, None)
        .await
        .unwrap_err();
    assert_eq!(code(&e), refused_with);
    let way_out = crate::onboard::owner_pin::way_out(name);
    assert!(e.message.contains(&way_out), "{}", e.message);

    let args = serde_json::from_value(json!({"safe": name, "disconnect": true})).unwrap();
    let done = svc.disconnect_wallet(args).await.unwrap();
    let done: Value = serde_json::from_str(&done.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(done["limits_proposals_withdrawn"], 1, "{done}");
    assert!(svc.pending_limits_proposals().unwrap().is_empty());
    // The old question can't be answered any more.
    svc.submit_setup_approval(CHAT, confirm, &o, None)
        .await
        .unwrap_err();
    assert!(!limits_active(&svc));

    ready(&svc, dir.path(), OPERATOR);
    approve_once(&svc).await;
    let active = svc.pipeline().mandates.active_global().unwrap();
    assert_eq!(active.mandate.safes, ["north"]);
}
