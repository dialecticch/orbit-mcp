//! A limit the owner signed for an address binds every transfer whose permission fixes that
//! address, through the full policy verdict. An address without one is checked as before.

use super::*;
use crate::pipeline::signed_recipient::{Earlier, earlier_send, fixed_recipient};

const RECIPIENT: &str = "0x5151515151515151515151515151515151515151";
const OTHER: &str = "0x6262626262626262626262626262626262626262";
const TRANSFER: &str = "transfer.transfer_to_address.erc20-allowlist-ab";
const GAS_VERB: &str = "unwrap_and_transfer_native_fixed";
/// One token: 6 decimals, $1 each.
const ONE: u64 = 1_000_000;

/// A root with one transfer of REFERENCE to `to`, under `name`. `selector` other than the transfer's
/// makes it a shape Orbit can't read.
async fn root_of(
    dir: &std::path::Path,
    name: &str,
    selector: &str,
    to: &str,
) -> crate::instructions::InstructionLibrary {
    let mut parts = name.splitn(3, '.');
    let (protocol, verb, label) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let to = to.trim_start_matches("0x").to_lowercase();
    let token = "77".repeat(20);
    let text = format!(
        r#"[instructions.{protocol}.{verb}."{label}"]
position_id = "77"
description = "a transfer"
is_debt = false
group_id = "77"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = [
  "0x{selector}010001ff000000ff{token}",
]
state = [
  "0x{z}{to}",
  "0x{zz}",
]
bitmap = "170141183460469231731687303715884105728"

[[instructions.{protocol}.{verb}."{label}".inputs_slots]]
index = 1
name = "amount_to_transfer"
type = "Uint"
"#,
        z = "0".repeat(24),
        zz = "0".repeat(64),
    );
    let file = dir.join(format!("{selector}{to}.rootfile.toml"));
    std::fs::write(&file, text).unwrap();
    crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(file))
        .await
        .unwrap()
}

/// A Safe whose root sends to `RECIPIENT` through a package, with `caps` signed.
async fn safe(caps: &str) -> (Harness, tempfile::TempDir) {
    safe_with(&["demo"], "a9059cbb", caps).await
}

async fn safe_with(names: &[&str], selector: &str, caps: &str) -> (Harness, tempfile::TempDir) {
    let mut h = harness().await;
    let dir = tempfile::tempdir().unwrap();
    let lib = root_of(dir.path(), TRANSFER, selector, RECIPIENT).await;
    h.ctx.libraries = Arc::new(BTreeMap::from([("demo".to_string(), lib)]));
    {
        let mut c = h.chain.lock().unwrap();
        c.route_registered = true;
        c.price = Some(usd(1));
        c.held = U256::from(5_000_000_000_000u64);
    }
    snapshot(&h, "demo", 18);
    let mut then = h.ctx.settings.clone();
    for (i, name) in (0x41u8..).zip(names.iter().filter(|n| **n != "demo")) {
        let mut cfg = h.cfg.clone();
        cfg.safe = Address::repeat_byte(i);
        then.machines.insert(name.to_string(), cfg);
        snapshot(&h, name, 6);
    }
    h.ctx.mandates = Arc::new(crate::policy::MandateRegistry::new(&then));
    let limits = crate::policy::global::parse_global(&format!(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = {names:?}\n\
         [global.cadence]\nmax_actions_per_hour = 9\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"10000\"\ndaily_deployment = \"100000\"\n{caps}\n\
         [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"5000\"\nabove_daily = \"90000\"\n",
    ))
    .unwrap();
    h.ctx
        .mandates
        .activate_global(&limits)
        .expect("limits activate");
    install_transfers(&h);
    (h, dir)
}

fn per_transfer(to: &str, cap: &str) -> String {
    format!("[global.caps.per_target]\n\"{to}\" = \"{cap}\"\n")
}

fn per_day(to: &str, cap: &str) -> String {
    format!("[global.caps.per_target_daily]\n\"{to}\" = \"{cap}\"\n")
}

fn snapshot(h: &Harness, machine: &str, decimals: u8) {
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: machine.into(),
            block: 90,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "5000000.00".into(),
            nav_currency: "USD".into(),
            positions_json: "[]".into(),
            balances_json: json!([{"address": REFERENCE}]).to_string(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(decimals),
        })
        .unwrap();
}

fn install_transfers(h: &Harness) {
    let mut m: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    m["package_id"] = json!("test/transfers");
    m["egress"] = json!(["transfer_to_address"]);
    m["directions"]["transfer_to_address"] = json!("increase");
    m["egress"].as_array_mut().unwrap().push(json!(GAS_VERB));
    m["directions"][GAS_VERB] = json!("increase");
    let packages = crate::packages::registry::PackageRegistry::new(h.ctx.settings.registry_dir());
    packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: "test/transfers".into(),
                version: "0.1.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: serde_json::from_value(m).unwrap(),
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    let map = crate::tools::build_provenance(&h.ctx.settings, &h.ctx.libraries, &packages);
    *h.ctx.provenance.write().unwrap() = map;
}

fn prepared(h: &Harness, raw: u64) -> (CallSpec, BuiltCall, SimulationResult) {
    let call = CallSpec::Harvest {
        action: TRANSFER.into(),
        params: serde_json::from_value(json!({"amount_to_transfer": raw.to_string()})).unwrap(),
        swap_orders: vec![],
    };
    let built =
        crate::writes::build_call(&h.cfg, h.ctx.lib("demo").unwrap(), &call).expect("it builds");
    let sim = SimulationResult {
        core_writer: None,
        sim_receipt: crate::writes::receipts::SimReceipt {
            id: "controlled".into(),
            issued_block: 100,
            expires_block: 120,
        },
        success: true,
        operating_mode: "OPEN".into(),
        block: 100,
        backend: "fork".into(),
        gas_estimate: None,
        gas_budget: None,
        expected: None,
        balance_diffs: vec![crate::writes::simulate::BalanceDiff {
            token: REFERENCE.to_checksum(None),
            before: Some("0".into()),
            after: Some("0".into()),
            delta: format!("-{raw}"),
        }],
        error: None,
        backend_override_ignored: None,
        fork_state: Some("clean".into()),
        fork_state_note: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: crate::writes::simulate::CallEcho {
            from: format!("{:#x}", h.cfg.safe),
            to: format!("{:#x}", built.to),
            data: format!("{}", built.data),
            value: built.value.to_string(),
        },
        policy: None,
        timings: None,
        ready_to_execute: None,
        next: None,
    };
    (call, built, sim)
}

async fn policy(h: &Harness, raw: u64) -> PolicyResult {
    policy_of(h, &prepared(h, raw)).await
}

async fn policy_of(
    h: &Harness,
    (call, built, sim): &(CallSpec, BuiltCall, SimulationResult),
) -> PolicyResult {
    crate::pipeline::policy_for(&h.ctx, "demo", &h.cfg, call, built, sim, true)
        .await
        .expect("the verdict evaluates")
}

async fn verdict(h: &Harness, raw: u64) -> String {
    rule_of(&policy(h, raw).await)
}

fn rule_of(result: &PolicyResult) -> String {
    match &result.verdict {
        Verdict::Allow => "allow".to_string(),
        Verdict::Deny { rule, .. } => rule.clone(),
        Verdict::NeedsReview { .. } => "review".to_string(),
    }
}

/// `raw` leaves the Safe, recorded as Orbit records it after a send.
async fn send(h: &Harness, id: &str, raw: u64) {
    let (call, built, sim) = prepared(h, raw);
    crate::pipeline::record_spend_if_deployment(
        &h.ctx, "demo", &h.cfg, &call, &built, &sim, None, id, true,
    )
    .await;
}

/// A send from before the recipient was noted, with the operation record it left (if any).
fn earlier(h: &Harness, machine: &str, id: &str, raw: &str, detail: Option<Value>) {
    let now = chrono::Utc::now().timestamp();
    let guard = h.ctx.indexer.lock().unwrap();
    guard
        .record_spend(&crate::indexer::SpendRow {
            machine: machine.into(),
            ts_unix: now - 60,
            kind: "increase".into(),
            notional_raw: raw.into(),
            ref_id: id.into(),
            recipient: None,
        })
        .unwrap();
    if let Some(detail) = detail {
        guard.record_operation(&op(id, machine, detail)).unwrap();
    }
}

fn op(id: &str, machine: &str, detail: Value) -> crate::indexer::store::OperationRow {
    crate::indexer::store::OperationRow {
        id: id.into(),
        machine: machine.into(),
        kind: "execute".into(),
        status: "executed".into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: None,
        detail_json: detail.to_string(),
        created_unix: 1,
        updated_unix: 1,
    }
}

fn transfer_record(name: &str) -> Value {
    json!({"action": name, "kind": "harvest", "params": {}, "swap_orders": [],
        "activity_provenance": {"version": 1, "chain": "hyperevm", "summary": {"kind": "erc20_transfer"}}})
}

/// 18 decimals, as `demo` counts.
fn whole(n: u64) -> String {
    format!("{n}000000000000000000")
}

#[tokio::test]
async fn an_address_without_a_signed_limit_is_checked_as_before() {
    // Limits for another address only, and none at all.
    let other = per_transfer(OTHER, "1") + &per_day(OTHER, "1");
    for caps in [other.as_str(), ""] {
        let (h, _dir) = safe(caps).await;
        // Nothing here can be matched to an address, and it still holds nothing back.
        earlier(&h, "demo", "old", &whole(9_000), None);
        let r = policy(&h, 4_000 * ONE).await;
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert!(
            !r.rules_evaluated.iter().any(|x| x.contains("per_target")),
            "{:?}",
            r.rules_evaluated
        );
        assert_eq!(verdict(&h, 6_000 * ONE).await, "review");
        assert_eq!(verdict(&h, 11_000 * ONE).await, "caps.per_tx");
        h.server.abort();
    }
}

#[tokio::test]
async fn one_transfer_is_held_to_the_limit_signed_for_its_address() {
    // The key's letter case doesn't matter.
    let key = RECIPIENT.to_uppercase().replacen("0X", "0x", 1);
    let (h, _dir) = safe(&per_transfer(&key, "400")).await;
    assert_eq!(verdict(&h, 399 * ONE).await, "allow");
    assert_eq!(verdict(&h, 400 * ONE).await, "allow", "exactly the limit");
    assert_eq!(verdict(&h, 400 * ONE + 1).await, "caps.per_target");
    // No daily limit was signed, so a second one goes too.
    send(&h, "first", 400 * ONE).await;
    assert_eq!(verdict(&h, 400 * ONE).await, "allow");
    h.server.abort();
}

#[tokio::test]
async fn a_daily_limit_holds_without_one_per_transfer() {
    let (h, _dir) = safe(&per_day(RECIPIENT, "400")).await;
    assert_eq!(verdict(&h, 400 * ONE).await, "allow", "exactly the limit");
    assert_eq!(verdict(&h, 400 * ONE + 1).await, "caps.per_target_daily");
    send(&h, "first", 300 * ONE).await;
    let rows = h.ctx.indexer.lock().unwrap().spends_since("demo", 0);
    assert_eq!(rows.unwrap()[0].recipient.as_deref(), Some(RECIPIENT));
    assert_eq!(verdict(&h, 100 * ONE).await, "allow", "400 of 400");
    assert_eq!(verdict(&h, 100 * ONE + 1).await, "caps.per_target_daily");
    h.server.abort();
}

#[tokio::test]
async fn a_limit_of_zero_lets_nothing_through() {
    for (caps, rule) in [
        (per_transfer(RECIPIENT, "0"), "caps.per_target"),
        (per_day(RECIPIENT, "0"), "caps.per_target_daily"),
    ] {
        let (h, _dir) = safe(&caps).await;
        assert_eq!(verdict(&h, 1).await, rule);
        h.server.abort();
    }
}

#[tokio::test]
async fn a_transfer_whose_value_is_unknown_is_refused() {
    let (h, _dir) = safe(&per_transfer(RECIPIENT, "400")).await;
    {
        let mut c = h.chain.lock().unwrap();
        c.route_registered = false;
        c.price = None;
    }
    let rule = verdict(&h, ONE).await;
    assert!(rule.starts_with("pricing."), "{rule}");
    h.server.abort();
}

/// The amount is held before the send leaves, under the lock that covers the check, so a second
/// send at the same moment sees it.
#[tokio::test]
async fn a_transfer_still_on_its_way_counts_for_the_next_one() {
    let (h, _dir) = safe(&per_day(RECIPIENT, "400")).await;
    let r = policy(&h, 300 * ONE).await;
    assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
    let held = crate::indexer::SpendRow {
        machine: "demo".into(),
        ts_unix: chrono::Utc::now().timestamp(),
        kind: "increase".into(),
        notional_raw: r.spend_notional_raw.unwrap().to_string(),
        ref_id: "on its way".into(),
        recipient: r.spend_recipient.map(|a| a.to_checksum(None)),
    };
    h.ctx.indexer.lock().unwrap().reserve_policy(&held).unwrap();
    assert_eq!(verdict(&h, 100 * ONE).await, "allow", "400 of 400");
    assert_eq!(verdict(&h, 101 * ONE).await, "caps.per_target_daily");
    h.server.abort();
}

#[tokio::test]
async fn two_wallets_share_one_days_limit() {
    let (h, _dir) = safe_with(&["demo", "second"], "a9059cbb", &per_day(RECIPIENT, "400")).await;
    h.ctx
        .indexer
        .lock()
        .unwrap()
        .record_spend(&crate::indexer::SpendRow {
            machine: "second".into(),
            ts_unix: chrono::Utc::now().timestamp(),
            kind: "increase".into(),
            notional_raw: (300 * ONE).to_string(),
            ref_id: "there".into(),
            recipient: Some(RECIPIENT.into()),
        })
        .unwrap();
    assert_eq!(verdict(&h, 100 * ONE).await, "allow", "400 of 400");
    assert_eq!(verdict(&h, 101 * ONE).await, "caps.per_target_daily");
    h.server.abort();
}

#[tokio::test]
async fn sends_from_before_the_recipient_was_noted_still_count() {
    let (h, _dir) = safe(&per_day(RECIPIENT, "400")).await;
    earlier(
        &h,
        "demo",
        "old",
        &whole(300),
        Some(transfer_record(TRANSFER)),
    );
    // A deposit of the same day is not a transfer to anyone.
    let deposit = json!({"kind": "manage_position", "mgmt_action": "aave.supply.USDC"});
    earlier(&h, "demo", "deposit", &whole(5_000), Some(deposit));
    assert_eq!(verdict(&h, 100 * ONE).await, "allow", "400 of 400");
    let r = policy(&h, 101 * ONE).await;
    let Verdict::Deny {
        rule, explanation, ..
    } = &r.verdict
    else {
        panic!("{:?}", r.verdict)
    };
    assert_eq!(rule, "caps.per_target_daily");
    assert!(!explanation.contains("can't tell"), "{explanation}");
    h.server.abort();
}

#[tokio::test]
async fn an_earlier_send_nobody_can_place_counts_in_full_and_says_until_when() {
    // No operation record, and a permission that is no longer in use.
    let gone = transfer_record("transfer.transfer_to_address.erc20-allowlist-cd");
    for detail in [None, Some(gone)] {
        let (h, _dir) = safe(&per_day(RECIPIENT, "400")).await;
        earlier(&h, "demo", "old", &whole(300), detail);
        assert_eq!(verdict(&h, 100 * ONE).await, "allow", "400 of 400");
        let r = policy(&h, 101 * ONE).await;
        let Verdict::Deny {
            rule, explanation, ..
        } = &r.verdict
        else {
            panic!("{:?}", r.verdict)
        };
        assert_eq!(rule, "caps.per_target_daily");
        let ends = chrono::Utc::now().timestamp() - 60 + 86_400;
        let day = chrono::DateTime::from_timestamp(ends, 0).unwrap();
        let day = day.format("%-d %b %Y").to_string();
        let words = r.limit_in_words.as_deref().expect("plain words");
        assert!(words.contains("counts them in full"), "{words}");
        assert!(words.contains(&format!("That ends by {day}")), "{words}");
        assert!(explanation.contains(words), "{explanation}");
        h.server.abort();
    }
}

#[tokio::test]
async fn a_transfer_that_waited_for_approval_is_checked_again_when_it_is_sent() {
    let caps = per_transfer(RECIPIENT, "7000") + &per_day(RECIPIENT, "9000");
    let (h, _dir) = safe(&caps).await;
    assert_eq!(verdict(&h, 6_000 * ONE).await, "review");
    // While it waits, another transfer goes to the same address.
    send(&h, "meanwhile", 4_000 * ONE).await;
    let (call, built, sim) = prepared(&h, 6_000 * ONE);
    let at_send =
        crate::pipeline::execution_policy(&h.ctx, "demo", &h.cfg, &call, &built, &sim, true)
            .await
            .unwrap()
            .expect("limits are signed");
    assert!(
        matches!(&at_send.verdict, Verdict::Deny { rule, .. } if rule == "caps.per_target_daily"),
        "{:?}",
        at_send.verdict
    );
    h.server.abort();
}

#[tokio::test]
async fn an_action_naming_a_limited_address_without_a_readable_recipient_is_refused() {
    let named = per_transfer(RECIPIENT, "400");
    let (h, _dir) = safe_with(&["demo"], "deadbeef", &named).await;
    assert_eq!(verdict(&h, ONE).await, "caps.per_target.unevaluable");
    h.server.abort();
    // Nor when no package declares it, which would make it neutral.
    let (h, _dir) = safe_with(&["demo"], "deadbeef", &named).await;
    h.ctx.provenance.write().unwrap().clear();
    assert_eq!(verdict(&h, ONE).await, "caps.per_target.unevaluable");
    h.server.abort();
    // Without a limit for that address it runs as before.
    for caps in [String::new(), per_transfer(OTHER, "400")] {
        let (h, _dir) = safe_with(&["demo"], "deadbeef", &caps).await;
        assert_eq!(verdict(&h, ONE).await, "allow");
        h.server.abort();
    }
    // The Safe's and the module's own addresses are in every action.
    let own = per_transfer(&h.cfg.safe.to_checksum(None), "1");
    let (h, _dir) = safe_with(&["demo"], "deadbeef", &own).await;
    assert_eq!(verdict(&h, 400 * ONE).await, "allow");
    h.server.abort();
}

#[tokio::test]
async fn a_limited_transfer_no_package_declares_is_refused() {
    let (h, _dir) = safe(&per_transfer(RECIPIENT, "400")).await;
    h.ctx.provenance.write().unwrap().clear();
    assert_eq!(verdict(&h, ONE).await, "caps.per_target.unevaluable");
    h.server.abort();
}

#[tokio::test]
async fn earlier_sends_are_placed_by_their_record() {
    let dir = tempfile::tempdir().unwrap();
    let to: Address = RECIPIENT.parse().unwrap();
    let bound = root_of(dir.path(), TRANSFER, "a9059cbb", RECIPIENT).await;
    let other = root_of(dir.path(), TRANSFER, "a9059cbb", OTHER).await;
    let label = "ops.transfer_to_address.USDC";
    let relabelled = root_of(dir.path(), label, "a9059cbb", OTHER).await;
    let call = json!({"kind": "harvest", "action": TRANSFER});
    let bridge = |r: &str| {
        json!({"bridge": "cctp_v2", "recipient": r,
            "activity_provenance": {"summary": {"kind": "bridge"}}})
    };
    let claim = json!({"kind": "harvest", "action": "merkl.claim.ALL",
        "activity_provenance": {"summary": {"kind": "harvest"}}});
    for (what, detail, lib, want) in [
        (
            "sent there",
            transfer_record(TRANSFER),
            Some(&bound),
            Earlier::ToIt,
        ),
        (
            "no receipt yet",
            json!({"broadcast_probe": {}, "call": call}),
            Some(&bound),
            Earlier::ToIt,
        ),
        (
            "an old one, as text",
            json!({"broadcast_probe": {}, "call": call.to_string()}),
            Some(&bound),
            Earlier::ToIt,
        ),
        (
            "another address",
            transfer_record(TRANSFER),
            Some(&other),
            Earlier::Elsewhere,
        ),
        (
            "a name that can move",
            transfer_record(label),
            Some(&relabelled),
            Earlier::Unknown,
        ),
        (
            "permission gone",
            transfer_record(label),
            Some(&bound),
            Earlier::Unknown,
        ),
        (
            "Safe gone",
            transfer_record(TRANSFER),
            None,
            Earlier::Unknown,
        ),
        ("a claim", claim, None, Earlier::Elsewhere),
        ("a swap", json!({"kind": "swap"}), None, Earlier::Elsewhere),
        ("a bridge there", bridge(RECIPIENT), None, Earlier::ToIt),
        (
            "a bridge elsewhere",
            bridge(OTHER),
            None,
            Earlier::Elsewhere,
        ),
        (
            "a bridge without one",
            json!({"kind": "bridge"}),
            None,
            Earlier::Unknown,
        ),
        ("an empty record", json!({}), Some(&bound), Earlier::Unknown),
    ] {
        assert_eq!(
            earlier_send(Some(&op("x", "demo", detail)), lib, to),
            want,
            "{what}"
        );
    }
    assert_eq!(earlier_send(None, Some(&bound), to), Earlier::Unknown);
}

#[tokio::test]
async fn the_recipient_is_the_permissions_never_a_parameter() {
    let (h, _dir) = safe("").await;
    let call = CallSpec::Harvest {
        action: TRANSFER.into(),
        params: serde_json::from_value(json!({"amount_to_transfer": "1", "to": OTHER})).unwrap(),
        swap_orders: vec![],
    };
    let to = fixed_recipient(&h.ctx, "demo", &call);
    assert_eq!(to, Some(RECIPIENT.parse().unwrap()));
    h.server.abort();
}

/// A root with one gas top-up: `raw` is unwrapped and sent to `RECIPIENT`, both fixed by the root.
async fn gas_root(dir: &std::path::Path, raw: u64) -> crate::instructions::InstructionLibrary {
    let selector = |s: &str| alloy::hex::encode(&alloy::primitives::keccak256(s)[..4]);
    let word = |a: &str| format!("{}{}", "0".repeat(24), a.trim_start_matches("0x"));
    let helper = "88".repeat(20);
    let text = format!(
        r#"[instructions.gas.{GAS_VERB}.operator]
position_id = "77"
description = "a gas top-up"
is_debt = false
group_id = "77"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = [
  "0x{approve}010001ff000000ff{token}",
  "0x{unwrap}010201ff000000ff{helper}",
]
state = ["0x{to_helper}", "0x{raw:064x}", "0x{to}"]
bitmap = "{bitmap}"
inputs_slots = []
"#,
        approve = selector("approve(address,uint256)"),
        unwrap = selector("unwrapAndSend(address,uint256)"),
        token = "77".repeat(20),
        to_helper = word(&helper),
        to = word(RECIPIENT),
        bitmap = 7u128 << 125,
    );
    let file = dir.join(format!("gas{raw}.rootfile.toml"));
    std::fs::write(&file, text).unwrap();
    crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(file))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_gas_top_up_is_held_to_the_limit_signed_for_its_address() {
    for (caps, raw, want) in [
        (per_transfer(RECIPIENT, "400"), 400 * ONE, "allow"),
        (
            per_transfer(RECIPIENT, "400"),
            400 * ONE + 1,
            "caps.per_target",
        ),
        (per_day(RECIPIENT, "400"), 400 * ONE, "allow"),
        (
            per_day(RECIPIENT, "400"),
            400 * ONE + 1,
            "caps.per_target_daily",
        ),
        (per_transfer(OTHER, "1"), 400 * ONE + 1, "allow"),
    ] {
        let (mut h, dir) = safe(&caps).await;
        let (_, _, sim) = prepared(&h, raw);
        let lib = gas_root(dir.path(), raw).await;
        h.ctx.libraries = Arc::new(BTreeMap::from([("demo".to_string(), lib)]));
        install_transfers(&h);
        let call = CallSpec::Harvest {
            action: format!("gas.{GAS_VERB}.operator"),
            params: Default::default(),
            swap_orders: vec![],
        };
        // Only a top-up Orbit can read counts here.
        let to = fixed_recipient(&h.ctx, "demo", &call);
        assert_eq!(to, Some(RECIPIENT.parse().unwrap()));
        let built = crate::writes::build_call(&h.cfg, h.ctx.lib("demo").unwrap(), &call).unwrap();
        let result = policy_of(&h, &(call, built, sim)).await;
        assert_eq!(rule_of(&result), want, "{raw}: {:?}", result.verdict);
        h.server.abort();
    }
}

#[tokio::test]
async fn a_bridge_to_a_recipient_the_owner_set_is_held_to_its_limit() {
    for (caps, to, raw, want) in [
        (
            per_transfer(RECIPIENT, "400"),
            RECIPIENT,
            400 * ONE,
            "allow",
        ),
        (
            per_transfer(RECIPIENT, "400"),
            RECIPIENT,
            400 * ONE + 1,
            "caps.per_target",
        ),
        (per_day(RECIPIENT, "400"), RECIPIENT, 400 * ONE, "allow"),
        (
            per_day(RECIPIENT, "400"),
            RECIPIENT,
            400 * ONE + 1,
            "caps.per_target_daily",
        ),
        // To the user's own Safe there, a limit on that address doesn't apply.
        (per_transfer(OTHER, "1"), OTHER, 400 * ONE, "allow"),
    ] {
        let (mut h, _dir) = safe(&caps).await;
        let lane = |recipient: &str| crate::settings::BridgeIntent {
            bridge_id: 1,
            dest_chain: "base".into(),
            input_token: REFERENCE,
            output_token: REFERENCE,
            recipient: Some(recipient.parse().unwrap()),
        };
        h.cfg.bridge_intents = vec![lane(RECIPIENT)];
        let mut there = h.cfg.clone();
        there.chain = "base".into();
        there.safe = OTHER.parse().unwrap();
        let machines = &mut h.ctx.settings.machines;
        machines.insert("demo".into(), h.cfg.clone());
        machines.insert("there".into(), there);
        let call = CallSpec::Bridge {
            order: crate::writes::BridgeOrderArgs {
                bridge_id: 1,
                dest_chain: "base".into(),
                recipient: Some(to.into()),
                input_token: REFERENCE.to_checksum(None),
                output_token: REFERENCE.to_checksum(None),
                input_amount: raw.to_string(),
                min_output_amount: raw.to_string(),
                amounts: Default::default(),
                fill_deadline_offset_s: None,
                cctp_finality: None,
            },
        };
        let owner_set = fixed_recipient(&h.ctx, "demo", &call);
        assert_eq!(owner_set.is_some(), to == RECIPIENT);
        // The limits read the order and the balance change, not the built bytes.
        let (_, built, sim) = prepared(&h, raw);
        let result = policy_of(&h, &(call, built, sim)).await;
        assert_eq!(rule_of(&result), want, "{raw}: {:?}", result.verdict);
        h.server.abort();
    }
}
