//! The generic runner, against a scripted chain and a
//! real library loaded from a rootfile (the signer leaf of the local fixture
//! manifest, `tests/fixtures/hyperliquid-markets/prototype-signer-step.json`).
use super::*;
use crate::packages::registry::InstalledPackage;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};

const SAFE: Address = alloy::primitives::address!("9999999999999999999999999999999999999999");
const MODULE: Address = alloy::primitives::address!("8888888888888888888888888888888888888888");
const OP: Address = alloy::primitives::address!("1111111111111111111111111111111111111111");
const OTHER: Address = alloy::primitives::address!("2222222222222222222222222222222222222222");

fn installed() -> Vec<InstalledPackage> {
    let m: crate::packages::PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype-signer-step.json"
    ))
    .unwrap();
    vec![InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    }]
}

/// The signer leaf: the operator word and the fixed name in its state, no
/// input slots (or one, when `slots`).
fn rootfile(operator: Address, slots: bool) -> String {
    let word = format!("0x{}", alloy::hex::encode(operator.into_word()));
    let mut s = format!(
        r#"
[instructions.hyperliquid.add_api_wallet.SIGNER]
position_id = "1104"
description = "Orbit's signer on your Hyperliquid account"
is_debt = false
group_id = "0"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = ["0x33dc3f54010001ff00000081694b33ec7ae7f9f402f2b5fc17063c03222f5809"]
state = ["{word}", "0x0000000000000000000000000000000000000000000000000000000000000040", "0x000000000000000000000000000000000000000000000000000000000000000d736166652d6f70657261746f7200000000000000000000000000000000000000"]
bitmap = "340282366920938463463374607431768211455"
"#
    );
    if slots {
        s.push_str(
            "[[instructions.hyperliquid.add_api_wallet.SIGNER.inputs_slots]]\nindex = 0\nname = \"agent\"\ntype = \"Address\"\n",
        );
    } else {
        s.push_str("inputs_slots = []\n");
    }
    s
}

const CASH: &str = r#"
[instructions.hyperliquid.deposit_usdc_for_perp.USDC]
position_id = "1100"
description = "cash"
is_debt = false
group_id = "0"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = ["0xeacf9ba6010100ff00000081694b33ec7ae7f9f402f2b5fc17063c03222f5809"]
state = ["0x0000000000000000000000000000000000000000000000000000000000000000"]
bitmap = "0"
inputs_slots = []
"#;

async fn library(raw: &str) -> InstructionLibrary {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), raw).unwrap();
    InstructionLibrary::load(&crate::settings::RootfileSource::Local(
        file.path().to_owned(),
    ))
    .await
    .unwrap()
}

/// A chain where the Safe's account exists from block `exists_from` on.
struct Script {
    head: AtomicU64,
    now: AtomicU64,
    exists_from: AtomicU64,
    unreadable: bool,
    paused: bool,
    result: Mutex<Option<Sent>>,
    sends: Mutex<Vec<(String, String)>>,
}

impl Script {
    fn new(head: u64, exists_from: u64) -> Self {
        Self {
            head: AtomicU64::new(head),
            now: AtomicU64::new(1_000_000),
            exists_from: AtomicU64::new(exists_from),
            unreadable: false,
            paused: false,
            result: Mutex::new(None),
            sends: Mutex::new(Vec::new()),
        }
    }
    fn sends(&self) -> Vec<(String, String)> {
        self.sends.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Chain for Script {
    async fn head(&self) -> Option<u64> {
        Some(self.head.load(Ordering::SeqCst))
    }
    async fn call(&self, target: Address, data: Vec<u8>, block: u64) -> Option<Vec<u8>> {
        assert_eq!(
            target,
            alloy::primitives::address!("0000000000000000000000000000000000000810")
        );
        // coreUserExists(<the Safe>): the closed vocabulary resolved.
        // A read precompile takes the bare argument, with no selector in front.
        assert_eq!(data.len(), 32);
        assert_eq!(&data[12..], SAFE.as_slice());
        if self.unreadable {
            return None;
        }
        let exists = block >= self.exists_from.load(Ordering::SeqCst);
        let mut word = vec![0u8; 32];
        word[31] = u8::from(exists);
        Some(word)
    }
    fn paused(&self) -> bool {
        self.paused
    }
    async fn send(&self, action: &str, key: &str) -> Sent {
        self.sends.lock().unwrap().push((action.into(), key.into()));
        let block = self.head.load(Ordering::SeqCst) + 1;
        self.result.lock().unwrap().clone().unwrap_or(Sent::Landed {
            tx: B256::repeat_byte(0x77),
            block,
        })
    }
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    async fn next_block(&self) {
        self.head.fetch_add(1, Ordering::SeqCst);
        self.now.fetch_add(2_000, Ordering::SeqCst);
    }
}

fn ctx(state: &Path) -> Ctx<'_> {
    Ctx {
        state,
        safe: SAFE,
        chain_id: 999,
        module: MODULE,
        operator: Some(OP),
        signer: Some(OP),
        // These steps name OP: here it stands for the Safe's own Hyperliquid key.
        hyperliquid_key: Some(OP),
        stopped: Default::default(),
    }
}

async fn run(state: &Path, chain: &Script, lib: &InstructionLibrary, mode: Mode) -> Vec<Outcome> {
    let pkgs = installed();
    let c = candidates(&pkgs, 999, lib);
    run_due(&ctx(state), chain, &c, mode).await
}

#[tokio::test]
async fn a_false_precondition_waits_and_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let chain = Script::new(100, u64::MAX);
    let out = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].state, "waiting_for_precondition");
    assert_eq!(out[0].effect, EFFECT);
    assert!(chain.sends().is_empty());
    let rec = store::load_all(dir.path(), SAFE, 999);
    assert_eq!(rec[0].status, Status::WaitingForPrecondition);
    // An unreadable check is not "true".
    let mut blind = Script::new(100, 0);
    blind.unreadable = true;
    let out = run(dir.path(), &blind, &lib, Mode::Explicit).await;
    assert_eq!(out[0].state, "waiting_for_precondition");
    assert!(blind.sends().is_empty());
}

#[tokio::test]
async fn a_true_precondition_sends_exactly_once_with_the_fixed_key() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let chain = Script::new(100, 50);
    let out = run(dir.path(), &chain, &lib, Mode::AfterSetup).await;
    assert_eq!(out[0].state, "sent");
    assert_eq!(out[0].block, Some(101));
    let digest = out[0].digest.unwrap();
    assert_eq!(
        chain.sends(),
        vec![(
            "hyperliquid.add_api_wallet.SIGNER".to_string(),
            format!("activation-{SAFE:x}-{digest:x}")
        )]
    );
    let rec = store::load(dir.path(), SAFE, 999, digest).unwrap().unwrap();
    assert_eq!(
        (rec.status, rec.block, rec.sends),
        (Status::Sent, Some(101), 1)
    );
    // The ledger file is owner-only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = store::dir(dir.path(), SAFE, 999).join(format!("{digest:x}.json"));
        assert_eq!(
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // A second automatic run sends nothing.
    for mode in [Mode::AfterSetup, Mode::Background] {
        let again = run(dir.path(), &chain, &lib, mode).await;
        assert_eq!(again[0].state, "already_sent");
    }
    assert_eq!(chain.sends().len(), 1);
}

#[tokio::test]
async fn an_explicit_retry_needs_a_false_precondition_at_the_block_before() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    // The account existed long before the send landed at 101: no retry.
    let chain = Script::new(100, 50);
    run(dir.path(), &chain, &lib, Mode::Explicit).await;
    let refused = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(refused[0].state, "already_sent");
    assert_eq!(refused[0].reason.as_deref(), Some(ALREADY_SENT));
    assert_eq!(chain.sends().len(), 1);

    // The account appeared AT the landing block (101): M−1 = 100 was false,
    // so the action was dropped; one retry, under a new idempotency key.
    let dir = tempfile::tempdir().unwrap();
    let chain = Script::new(100, 101);
    // First: the precondition is false at the head (100), nothing is sent.
    assert_eq!(
        run(dir.path(), &chain, &lib, Mode::Explicit).await[0].state,
        "waiting_for_precondition"
    );
    // A send that lands where the account only then appears.
    chain.head.store(101, Ordering::SeqCst);
    *chain.result.lock().unwrap() = Some(Sent::Landed {
        tx: B256::repeat_byte(1),
        block: 101,
    });
    assert_eq!(
        run(dir.path(), &chain, &lib, Mode::Explicit).await[0].state,
        "sent"
    );
    *chain.result.lock().unwrap() = None;
    chain.head.store(105, Ordering::SeqCst);
    let retried = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(retried[0].state, "sent");
    let keys: Vec<String> = chain.sends().into_iter().map(|(_, k)| k).collect();
    assert_eq!(keys.len(), 2);
    assert!(keys[1].ends_with("-1"), "{keys:?}");
    // Automatic runs never retry.
    assert_eq!(
        run(dir.path(), &chain, &lib, Mode::Background).await[0].state,
        "already_sent"
    );
    assert_eq!(chain.sends().len(), 2);
}

#[tokio::test]
async fn a_leaf_not_in_the_live_root_is_refused_explicitly_and_skipped_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(CASH).await;
    let chain = Script::new(100, 0);
    let out = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(out[0].state, "not_in_root");
    assert_eq!(out[0].reason.as_deref(), Some(NOT_IN_ROOT));
    assert!(
        run(dir.path(), &chain, &lib, Mode::AfterSetup)
            .await
            .is_empty()
    );
    assert!(chain.sends().is_empty());
}

#[tokio::test]
async fn nothing_is_sent_while_paused() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let mut chain = Script::new(100, 0);
    chain.paused = true;
    let out = run(dir.path(), &chain, &lib, Mode::AfterSetup).await;
    assert_eq!(out[0].state, "paused");
    assert!(chain.sends().is_empty());
}

#[tokio::test]
async fn the_sending_key_must_be_the_operator_the_leaf_names() {
    let dir = tempfile::tempdir().unwrap();
    let pkgs = installed();
    let chain = Script::new(100, 0);
    // The configured operator is not the signing key.
    let lib = library(&rootfile(OP, false)).await;
    let c = candidates(&pkgs, 999, &lib);
    let mut wrong = ctx(dir.path());
    wrong.signer = Some(OTHER);
    let out = run_due(&wrong, &chain, &c, Mode::Explicit).await;
    assert_eq!(out[0].reason.as_deref(), Some(NOT_THE_OPERATOR));
    // The leaf names another operator.
    let other = library(&rootfile(OTHER, false)).await;
    let out = run(dir.path(), &chain, &other, Mode::Explicit).await;
    assert_eq!(out[0].state, "refused");
    assert_eq!(out[0].reason.as_deref(), Some(NOT_THE_OPERATOR));
    assert!(chain.sends().is_empty());
}

/// DIA-3417: a signer step naming the Safe's own Hyperliquid key is sent by the operator; one
/// naming the operator or any other key is refused, also while the Safe has no key of its own.
#[tokio::test]
async fn a_signer_step_names_the_safes_own_key_and_never_the_operator() {
    const HL: Address = alloy::primitives::address!("3333333333333333333333333333333333333333");
    let dir = tempfile::tempdir().unwrap();
    let pkgs = installed();
    let lib = library(&rootfile(HL, false)).await;
    let c = candidates(&pkgs, 999, &lib);
    let mut with_key = ctx(dir.path());
    with_key.hyperliquid_key = Some(HL);
    // Without the key on this machine, a leaf naming it is not Orbit's.
    let chain = Script::new(100, 0);
    let out = run_due(&ctx(dir.path()), &chain, &c, Mode::Explicit).await;
    assert_eq!(out[0].reason.as_deref(), Some(NOT_THE_OPERATOR));
    let out = run_due(&with_key, &chain, &c, Mode::Explicit).await;
    assert_eq!(out[0].state, "sent", "{out:?}");
    assert_eq!(chain.sends().len(), 1);
    // Once the Safe has its key, a step that names the operator would put the operator back.
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy = library(&rootfile(OP, false)).await;
    let chain = Script::new(100, 0);
    let mut ctx2 = ctx(legacy_dir.path());
    ctx2.hyperliquid_key = Some(HL);
    let out = run_due(
        &ctx2,
        &chain,
        &candidates(&pkgs, 999, &legacy),
        Mode::Explicit,
    )
    .await;
    assert_eq!(out[0].reason.as_deref(), Some(NOT_THE_OPERATOR), "{out:?}");
    assert!(chain.sends().is_empty());
    // Also before the Safe has one: the operator is never registered at Hyperliquid.
    ctx2.hyperliquid_key = None;
    let out = run_due(
        &ctx2,
        &chain,
        &candidates(&pkgs, 999, &legacy),
        Mode::Explicit,
    )
    .await;
    assert_eq!(out[0].reason.as_deref(), Some(NOT_THE_OPERATOR), "{out:?}");
    assert!(chain.sends().is_empty());
}

#[tokio::test]
async fn a_rotation_is_a_new_leaf_that_runs_once_in_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let chain = Script::new(100, 0);
    let old = library(&rootfile(OP, false)).await;
    let first = run(dir.path(), &chain, &old, Mode::Background).await;
    assert_eq!(first[0].state, "sent");
    let new = library(&rootfile(OTHER, false)).await;
    let pkgs = installed();
    let c = candidates(&pkgs, 999, &new);
    let mut rotated = ctx(dir.path());
    rotated.operator = Some(OTHER);
    rotated.signer = Some(OTHER);
    rotated.hyperliquid_key = Some(OTHER);
    let second = run_due(&rotated, &chain, &c, Mode::Background).await;
    assert_eq!(second[0].state, "sent");
    assert_ne!(first[0].digest, second[0].digest);
    assert_eq!(chain.sends().len(), 2);
}

#[tokio::test]
async fn a_failed_receipt_is_recorded_and_not_resent_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let chain = Script::new(100, 0);
    *chain.result.lock().unwrap() = Some(Sent::Failed {
        tx: Some(B256::repeat_byte(2)),
        block: Some(101),
        error: "The step reverted.".into(),
    });
    let out = run(dir.path(), &chain, &lib, Mode::AfterSetup).await;
    assert_eq!(out[0].state, "failed");
    let rec = store::load_all(dir.path(), SAFE, 999);
    assert_eq!(rec[0].status, Status::Failed);
    assert_eq!(rec[0].error.as_deref(), Some("The step reverted."));
    assert_eq!(
        run(dir.path(), &chain, &lib, Mode::Background).await[0].state,
        "failed"
    );
    assert_eq!(chain.sends().len(), 1);
    // The agent may ask for it again.
    *chain.result.lock().unwrap() = None;
    assert_eq!(
        run(dir.path(), &chain, &lib, Mode::Explicit).await[0].state,
        "sent"
    );
}

#[tokio::test]
async fn after_setup_waits_for_the_precondition_block_by_block() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let chain = Script::new(100, 103);
    let out = run(dir.path(), &chain, &lib, Mode::AfterSetup).await;
    assert_eq!(out[0].state, "sent");
    assert_eq!(chain.head.load(Ordering::SeqCst), 103);
    // ...but not for more than WAIT.
    let dir = tempfile::tempdir().unwrap();
    let never = Script::new(100, u64::MAX);
    let out = run(dir.path(), &never, &lib, Mode::AfterSetup).await;
    assert_eq!(out[0].state, "waiting_for_precondition");
    assert!(never.now_ms() - 1_000_000 >= WAIT.as_millis() as u64);
}

#[tokio::test]
async fn a_step_that_takes_values_is_never_run() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, true)).await;
    let chain = Script::new(100, 0);
    let out = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(out[0].reason.as_deref(), Some(NOT_FIXED));
    assert!(chain.sends().is_empty());
    // And composition refuses it in the first place .
    let pkgs = installed();
    let d = crate::packages::activation_steps::declarations_for(&pkgs, 999);
    let p = crate::compose::CaliberPosition {
        position_id: "1104".into(),
        group_id: "0".into(),
        description: "s".into(),
        instruction_key: "hyperliquid-signer".into(),
        vars: Default::default(),
        position_tokens: vec![],
        tags: vec![],
        source: crate::perp_markets::SOURCE.into(),
        also_from: vec![],
    };
    let refusal =
        crate::packages::activation_steps::fully_bound_refusal(&d, std::slice::from_ref(&p), &lib)
            .unwrap();
    assert!(refusal.contains("takes values"), "{refusal}");
    let fixed = library(&rootfile(OP, false)).await;
    assert!(
        crate::packages::activation_steps::fully_bound_refusal(
            &d,
            std::slice::from_ref(&p),
            &fixed
        )
        .is_none()
    );
    let empty = library(CASH).await;
    assert!(
        crate::packages::activation_steps::fully_bound_refusal(&d, &[p], &empty)
            .unwrap()
            .contains("no such action")
    );
}

#[tokio::test]
async fn an_unreadable_record_refuses_to_send() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let pkgs = installed();
    let Candidate::Live { digest, .. } = &candidates(&pkgs, 999, &lib)[0] else {
        panic!("live")
    };
    let d = store::dir(dir.path(), SAFE, 999);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(format!("{digest:x}.json")), b"not json").unwrap();
    let chain = Script::new(100, 0);
    let out = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(out[0].reason.as_deref(), Some(RECORD_UNREADABLE));
    assert!(chain.sends().is_empty());
}

#[test]
fn expectations_compare_the_first_word() {
    let t = {
        let mut w = vec![0u8; 32];
        w[31] = 1;
        w
    };
    let f = vec![0u8; 32];
    assert!(matches_expect("true", &t) && !matches_expect("true", &f));
    assert!(matches_expect("false", &f) && !matches_expect("false", &t));
    assert!(matches_expect("1", &t) && matches_expect("nonzero", &t));
    assert!(!matches_expect("true", &[]), "no word is not true");
    assert!(!matches_expect("maybe", &t));
}

#[tokio::test]
async fn compose_keeps_declined_and_confirmed_steps_out() {
    let dir = tempfile::tempdir().unwrap();
    let pkgs = installed();
    let lib = library(&rootfile(OP, false)).await;
    let signer = crate::compose::CaliberPosition {
        position_id: "1104".into(),
        group_id: "0".into(),
        description: "Orbit's signer on your Hyperliquid account".into(),
        instruction_key: "hyperliquid-signer".into(),
        vars: Default::default(),
        position_tokens: vec![],
        tags: vec![],
        source: crate::perp_markets::SOURCE.into(),
        also_from: vec![],
    };
    // Nothing declined, nothing confirmed: nothing changes.
    let none = compose_changes(
        dir.path(),
        SAFE,
        999,
        &pkgs,
        std::slice::from_ref(&signer),
        &lib,
        &Default::default(),
    );
    assert_eq!(none, ComposeChanges::default());
    assert!(!none.excludes(&signer));
    // Declined: never added, and dropped if live.
    let declined: BTreeSet<String> = [crate::perp_markets::PACKAGE.to_string()].into();
    let first = compose_changes(dir.path(), SAFE, 999, &pkgs, &[], &lib, &declined);
    assert!(first.excludes(&signer) && first.remove.is_empty());
    let later = compose_changes(
        dir.path(),
        SAFE,
        999,
        &pkgs,
        std::slice::from_ref(&signer),
        &lib,
        &declined,
    );
    assert!(later.remove.contains("1104"));
    // Once the effect is confirmed for the live leaf, the next update drops it.
    let chain = Script::new(100, 0);
    let out = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    let rec = store::load(dir.path(), SAFE, 999, out[0].digest.unwrap())
        .unwrap()
        .unwrap();
    let kept = compose_changes(
        dir.path(),
        SAFE,
        999,
        &pkgs,
        std::slice::from_ref(&signer),
        &lib,
        &Default::default(),
    );
    assert!(kept.remove.is_empty(), "sent is not confirmed");
    assert!(store::mark_effect_confirmed(dir.path(), &rec, 5).unwrap());
    assert!(
        !store::mark_effect_confirmed(
            dir.path(),
            &store::load(dir.path(), SAFE, 999, rec.digest)
                .unwrap()
                .unwrap(),
            6
        )
        .unwrap()
    );
    let dropped = compose_changes(
        dir.path(),
        SAFE,
        999,
        &pkgs,
        std::slice::from_ref(&signer),
        &lib,
        &Default::default(),
    );
    assert!(dropped.remove.contains("1104") && dropped.excludes(&signer));
    // The status rows say so.
    let rows = status_rows(dir.path(), SAFE, 999, &pkgs, &lib);
    assert_eq!(rows[0]["state"], "sent");
    assert_eq!(rows[0]["effect_confirmed"], true);
}

#[test]
fn the_setup_sentences_are_the_specified_ones() {
    let label = "Orbit's signer on your Hyperliquid account";
    assert_eq!(
        finishing_sentence(label),
        "Orbit is finishing one more step for Orbit's signer on your Hyperliquid account. It needs nothing from you."
    );
    assert_eq!(
        waiting_sentence(label),
        "Orbit finishes setting up Orbit's signer on your Hyperliquid account once your first deposit arrives."
    );
}

/// The owner's stop for a step's feature keeps it from running.
#[tokio::test]
async fn a_stopped_step_never_runs() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let pkgs = installed();
    let c = candidates(&pkgs, 999, &lib);
    let chain = Script::new(100, 0);
    let mut stopped = ctx(dir.path());
    stopped.stopped = ["hyperliquid-signer".to_string()].into();
    let out = run_due(&stopped, &chain, &c, Mode::Explicit).await;
    assert_eq!(out[0].state, "paused");
    assert_eq!(out[0].reason.as_deref(), Some(STOPPED));
    assert!(chain.sends().is_empty());
}

/// A write re-reads the record, so a run that started before another
/// run's send never overwrites that send.
#[tokio::test]
async fn a_stale_run_never_overwrites_a_newer_send() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let chain = Script::new(100, 0);
    let sent = run(dir.path(), &chain, &lib, Mode::Explicit).await;
    assert_eq!(sent[0].state, "sent");
    let pkgs = installed();
    let Candidate::Live {
        declared,
        position_id,
        action,
        digest,
        ..
    } = &candidates(&pkgs, 999, &lib)[0]
    else {
        panic!("live")
    };
    // A run that loaded "no record" before the send writes "waiting".
    write(
        &ctx(dir.path()),
        declared,
        position_id,
        action,
        *digest,
        None,
        |r| {
            if r.status != Status::Sent {
                r.status = Status::WaitingForPrecondition;
            }
        },
    )
    .unwrap();
    let rec = store::load(dir.path(), SAFE, 999, *digest)
        .unwrap()
        .unwrap();
    assert_eq!((rec.status, rec.sends), (Status::Sent, 1));
}

#[test]
fn only_hyperevms_read_precompiles_are_asked_without_a_selector() {
    let exists = alloy::primitives::address!("0000000000000000000000000000000000000810");
    assert!(is_l1_read(999, exists));
    assert!(!is_l1_read(8453, exists), "another chain");
    assert!(!is_l1_read(999, SAFE), "a contract");
    let writer = alloy::primitives::address!("3333333333333333333333333333333333333333");
    assert!(!is_l1_read(999, writer));
}

#[tokio::test]
async fn a_step_whose_key_is_already_registered_is_never_sent_and_leaves_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library(&rootfile(OP, false)).await;
    let pkgs = installed();
    let record = |now| {
        let steps = candidates(&pkgs, 999, &lib);
        already_in_effect(dir.path(), SAFE, 999, &steps[0], now).unwrap()
    };
    assert!(record(5));
    assert!(!record(6), "recorded once");
    let chain = Script::new(100, 50);
    for mode in [Mode::AfterSetup, Mode::Background, Mode::Explicit] {
        assert_eq!(
            run(dir.path(), &chain, &lib, mode).await[0].state,
            "already_sent"
        );
    }
    assert!(chain.sends().is_empty());
    let rec = &store::load_all(dir.path(), SAFE, 999)[0];
    assert_eq!((rec.sends, rec.effect_confirmed_at_ms), (0, Some(5)));
}
