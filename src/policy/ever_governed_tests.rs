//! A mandate that exists but does not load never turns policy off.

use super::ever_governed::{
    Leaf, MARKER_FILE, corridor_exempt, corridor_exemption, execute_without_mandate,
    mainnet_mandate_ok, simulate_without_mandate,
};
use super::{MandateRegistry, parse_global};
use crate::{error::Error, settings::Settings, writes::build::CallSpec};
use alloy::primitives::Address;

fn settings(dir: &std::path::Path) -> Settings {
    let toml = r#"
[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#;
    let mut s: Settings = toml::from_str(toml).unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s
}

fn registry(dir: &std::path::Path) -> MandateRegistry {
    MandateRegistry::new(&settings(dir))
}

fn g1_body(mode: &str) -> String {
    format!(
        "[mandate]\nschema = \"g1\"\nversion = 3\nsafes = [\"demo\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
         [global.review]\nmode = \"{mode}\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
    )
}

fn mandates_dir(dir: &std::path::Path) -> std::path::PathBuf {
    let d = dir.join("mandates");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// No loaded leaf and no known keys.
fn no_leaf() -> Leaf<'static> {
    Leaf {
        leaf: None,
        own_keys: Vec::new(),
    }
}

const OPERATOR: Address = Address::repeat_byte(0xa1);
const GUARDIAN: Address = Address::repeat_byte(0xa2);
const STRANGER: Address = Address::repeat_byte(0xee);
const GAS_ACTION: &str = "gas_top_up.unwrap_and_transfer_native_fixed.operator";
const TOKEN_ACTION: &str = "erc20_transfers.transfer_to_address.USDC";

/// The install's own operator and guardian, with the leaf the call names.
fn own(leaf: Option<&crate::instructions::Action>) -> Leaf<'_> {
    Leaf {
        leaf,
        own_keys: vec![OPERATOR, GUARDIAN],
    }
}

/// A fixed Gas Top Up leaf (approve + unwrapAndSend) that pays `recipient`.
fn gas_leaf(recipient: Address) -> crate::instructions::Action {
    use alloy::primitives::{B256, Bytes, U128, U256, keccak256};
    let (token, helper) = (Address::repeat_byte(1), Address::repeat_byte(2));
    let word = |a: Address| {
        let mut w = vec![0; 12];
        w.extend_from_slice(a.as_slice());
        Bytes::from(w)
    };
    let command = |signature: &str, args: [u8; 2], target: Address| {
        let mut c = [0u8; 32];
        c[..4].copy_from_slice(&keccak256(signature)[..4]);
        c[4] = 1;
        c[5..7].copy_from_slice(&args);
        c[7] = 255;
        c[11] = 255;
        c[12..].copy_from_slice(target.as_slice());
        B256::from(c)
    };
    crate::instructions::Action {
        qualified_name: GAS_ACTION.into(),
        protocol: "gas_top_up".into(),
        action: "unwrap_and_transfer_native_fixed".into(),
        token: "operator".into(),
        kind: crate::instructions::ActionKind::Harvest,
        leaf_hash: B256::ZERO,
        params: vec![],
        proof: vec![],
        instruction: transpiler::types::MakinaInstruction {
            position_id: U256::from(1),
            description: None,
            tags: vec![],
            is_debt: false,
            group_id: U256::ZERO,
            instruction_type: transpiler::types::InstructionType::Harvest,
            affected_tokens: vec![],
            position_tokens: vec![],
            commands: vec![
                command("approve(address,uint256)", [0, 1], token),
                command("unwrapAndSend(address,uint256)", [2, 1], helper),
            ],
            state: vec![
                word(helper),
                Bytes::from(U256::from(500).to_be_bytes::<32>().to_vec()),
                word(recipient),
            ],
            bitmap: U128::from(7u128 << 125),
            inputs_slots: vec![],
        },
    }
}

/// A Token Transfers leaf (one `transfer`, the amount chosen at run time) to `recipient`.
fn token_leaf(recipient: Address) -> crate::instructions::Action {
    use alloy::primitives::{Bytes, U128, keccak256};
    let mut a = gas_leaf(recipient);
    a.qualified_name = TOKEN_ACTION.into();
    a.action = "transfer_to_address".into();
    a.instruction.commands.truncate(1);
    a.instruction.commands[0][..4].copy_from_slice(&keccak256("transfer(address,uint256)")[..4]);
    let mut word = vec![0; 12];
    word.extend_from_slice(recipient.as_slice());
    a.instruction.state[0] = Bytes::from(word);
    a.instruction.commands[0][5] = 0;
    a.instruction.bitmap = U128::from(1u128 << 127);
    a.instruction.inputs_slots = vec![transpiler::types::RootfileInputSlot {
        index: 1,
        name: "amount_to_transfer".into(),
        r#type: transpiler::types::InputSlotType::Uint,
        meta_type: None,
    }];
    a.params = vec![crate::instructions::ActionParam {
        name: "amount_to_transfer".into(),
        state_index: 1,
        kind: "uint".into(),
        has_meta_type: false,
    }];
    a
}

fn manage(action: &str) -> CallSpec {
    serde_json::from_value(serde_json::json!({
        "kind": "manage_position",
        "mgmt_action": action,
    }))
    .unwrap()
}

fn swap() -> CallSpec {
    serde_json::from_value(serde_json::json!({ "kind": "swap" })).unwrap()
}

fn harvest(action: &str) -> CallSpec {
    CallSpec::Harvest {
        action: action.into(),
        params: Default::default(),
        swap_orders: vec![],
    }
}

fn transfer() -> CallSpec {
    serde_json::from_value(serde_json::json!({
        "kind": "manage_position",
        "mgmt_action": "ops.transfer_to_address.USDC",
    }))
    .unwrap()
}

fn assert_unavailable(r: crate::error::Result<impl std::fmt::Debug>) {
    assert_refused(r, "mandate.unavailable");
}

fn assert_refused(r: crate::error::Result<impl std::fmt::Debug>, expected: &str) {
    match r {
        Err(Error::PolicyDenied {
            rule,
            explanation,
            remediation,
        }) => {
            assert_eq!(rule, expected);
            assert!(
                explanation.starts_with("Nothing was sent."),
                "{explanation}"
            );
            assert!(
                remediation.as_deref().unwrap_or("").contains("owner page"),
                "the refusal must send the owner to the owner page: {remediation:?}"
            );
        }
        other => panic!("expected the {expected} refusal, got {other:?}"),
    }
}

/// Every corridor action refuses, and a non-corridor action is not exempted.
fn assert_every_corridor_action_refuses(reg: &MandateRegistry) {
    assert_every_corridor_action_refuses_with(reg, "mandate.unavailable");
}

fn assert_every_corridor_action_refuses_with(reg: &MandateRegistry, rule: &str) {
    assert_refused(corridor_exemption(reg, "demo"), rule);
    for call in [
        swap(),
        harvest("ops.transfer_to_address.USDC"),
        harvest("morpho.claim_rewards.X"),
        transfer(),
    ] {
        assert_refused(corridor_exempt(reg, "demo", &call, &no_leaf()), rule);
    }
}

#[test]
fn a_never_governed_fleet_keeps_the_corridor_exemption() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    assert!(reg.active_global().is_none());
    assert!(corridor_exemption(&reg, "demo").is_ok());
    // A swap, a reward claim, an approval, and a gas top-up to the install's own operator.
    let top_up = gas_leaf(OPERATOR);
    for (call, leaf) in [
        (swap(), no_leaf()),
        (harvest("morpho.claim_rewards.X"), no_leaf()),
        (manage("ops.approve_spender.USDC"), no_leaf()),
        (harvest(GAS_ACTION), own(Some(&top_up))),
    ] {
        assert!(
            corridor_exempt(&reg, "demo", &call, &leaf).unwrap(),
            "{call:?}"
        );
    }
    let venue: CallSpec = serde_json::from_value(serde_json::json!({
        "kind": "manage_position",
        "mgmt_action": "aavev3.add_collateral.USDC",
    }))
    .unwrap();
    assert!(
        !corridor_exempt(&reg, "demo", &venue, &no_leaf()).unwrap(),
        "a venue position is never a corridor action"
    );
}

#[test]
fn a_corrupt_mandate_file_refuses_every_corridor_action() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        mandates_dir(dir.path()).join("global.toml"),
        "[mandate\nthis is not toml",
    )
    .unwrap();
    let reg = registry(dir.path());
    assert!(
        reg.active_global().is_none(),
        "the corrupt file does not load"
    );
    assert!(reg.refused_document_for("demo", "OPEN").is_some());
    assert_every_corridor_action_refuses(&reg);
}

#[test]
fn an_unknown_review_mode_refuses_every_corridor_action() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        parse_global(&g1_body("whenever")).is_err(),
        "an unknown review mode must not parse"
    );
    std::fs::write(
        mandates_dir(dir.path()).join("global.toml"),
        g1_body("whenever"),
    )
    .unwrap();
    let reg = registry(dir.path());
    assert!(reg.active_global().is_none());
    assert_every_corridor_action_refuses(&reg);
}

#[test]
fn a_present_mandate_without_the_marker_still_refuses() {
    // A document from an earlier Orbit, or one placed by hand, never wrote the
    // marker. Its presence alone ends the exemption.
    let dir = tempfile::tempdir().unwrap();
    let mandates = mandates_dir(dir.path());
    std::fs::write(mandates.join("demo.toml"), "not a mandate").unwrap();
    let reg = registry(dir.path());
    assert!(!mandates.join(MARKER_FILE).exists());
    assert_every_corridor_action_refuses(&reg);
}

#[test]
fn activation_records_the_marker_and_it_outlives_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    let doc = parse_global(&g1_body("veto_window")).unwrap();
    reg.activate_global(&doc).unwrap();
    let marker = reg.global_mandate_path().with_file_name(MARKER_FILE);
    assert!(marker.exists(), "activation records that a mandate governs");

    // Rollback removes the document; the fleet stays known as governed.
    reg.deactivate_global().unwrap();
    let floor = reg
        .global_mandate_path()
        .with_file_name("global-floor.toml");
    std::fs::remove_file(floor).unwrap();
    assert!(!reg.global_mandate_path().exists());
    assert_every_corridor_action_refuses_with(&reg, "mandate.removed");
}

/// Once any Safe has signed limits, every Safe needs them.
#[test]
fn a_safe_not_covered_by_signed_limits_is_told_so() {
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"
[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true

[safes.other]
chain = "base"
safe = "0x0000000000000000000000000000000000000003"
module = "0x0000000000000000000000000000000000000004"
"#;
    let mut s: Settings = toml::from_str(toml).unwrap();
    s.state_dir = Some(dir.path().to_path_buf());
    let mandates = mandates_dir(dir.path());
    std::fs::write(
        mandates.join("other.toml"),
        "signed limits for the other safe",
    )
    .unwrap();
    let reg = MandateRegistry::new(&s);
    assert_every_corridor_action_refuses_with(&reg, "mandate.safe_not_covered");
    // The other Safe's own document, refused, is the unloadable case for it.
    assert_refused(corridor_exemption(&reg, "other"), "mandate.unavailable");
    match corridor_exemption(&reg, "demo") {
        Err(Error::PolicyDenied {
            explanation,
            remediation,
            ..
        }) => {
            assert!(
                explanation.contains("every Safe needs them"),
                "{explanation}"
            );
            assert!(
                remediation.unwrap().contains("include this Safe"),
                "the remedy names the fix"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn loading_a_document_written_before_the_marker_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let mandates = mandates_dir(dir.path());
    std::fs::write(mandates.join("global.toml"), g1_body("veto_window")).unwrap();
    let reg = registry(dir.path());
    assert!(reg.active_global().is_some());
    assert!(mandates.join(MARKER_FILE).exists());
}

#[cfg(unix)]
#[test]
fn a_marker_that_cannot_be_checked_refuses() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mandates = mandates_dir(dir.path());
    let reg = registry(dir.path());
    std::fs::set_permissions(&mandates, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root ignores directory permissions; the check is meaningless there.
    let blocked = std::fs::symlink_metadata(mandates.join(MARKER_FILE))
        .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound);
    let result = corridor_exemption(&reg, "demo");
    std::fs::set_permissions(&mandates, std::fs::Permissions::from_mode(0o700)).unwrap();
    if blocked {
        assert_unavailable(result);
    }
}

/// A governed fleet whose mandate is corrupt, as every call site sees it.
fn governed_and_corrupt(dir: &std::path::Path) -> MandateRegistry {
    let reg = registry(dir);
    let doc = parse_global(&g1_body("veto_window")).unwrap();
    reg.activate_global(&doc).unwrap();
    std::fs::write(reg.global_mandate_path(), "[mandate\nbroken").unwrap();
    // A fresh process: nothing loaded, the file refused.
    let fresh = registry(dir);
    assert!(fresh.active_global().is_none());
    fresh
}

#[test]
fn simulate_refuses_on_a_governed_fleet_with_a_corrupt_mandate() {
    let dir = tempfile::tempdir().unwrap();
    let reg = governed_and_corrupt(dir.path());
    for call in [swap(), harvest("ops.transfer_to_address.USDC"), transfer()] {
        let v = simulate_without_mandate(&reg, &call, "demo".into(), &no_leaf());
        assert_eq!(v["verdict"], "deny", "{call:?}: {v}");
        assert_eq!(v["rule"], "mandate.unavailable", "{v}");
    }
    let fresh = tempfile::tempdir().unwrap();
    let v = simulate_without_mandate(&registry(fresh.path()), &swap(), "demo".into(), &no_leaf());
    assert_eq!(
        v["verdict"], "allow",
        "a never-governed fleet keeps the corridor"
    );
}

#[test]
fn execute_refuses_on_a_governed_fleet_with_a_corrupt_mandate() {
    let dir = tempfile::tempdir().unwrap();
    let reg = governed_and_corrupt(dir.path());
    for call in [swap(), harvest("ops.transfer_to_address.USDC"), transfer()] {
        assert_unavailable(execute_without_mandate(
            &reg,
            &call,
            "demo".into(),
            &no_leaf(),
        ));
    }
    let fresh = tempfile::tempdir().unwrap();
    assert!(
        execute_without_mandate(&registry(fresh.path()), &swap(), "demo".into(), &no_leaf())
            .is_ok()
    );
}

#[test]
fn the_mainnet_gate_refuses_on_a_governed_fleet_with_a_corrupt_mandate() {
    let dir = tempfile::tempdir().unwrap();
    let reg = governed_and_corrupt(dir.path());
    assert_unavailable(mainnet_mandate_ok(
        &reg,
        "demo",
        false,
        "swap",
        "{}",
        &no_leaf(),
    ));
    assert_unavailable(mainnet_mandate_ok(
        &reg,
        "demo",
        false,
        "manage_position",
        r#"{"mgmt_action":"ops.transfer_to_address.USDC"}"#,
        &no_leaf(),
    ));
    assert!(mainnet_mandate_ok(&reg, "demo", true, "swap", "{}", &no_leaf()).unwrap());
    let fresh = tempfile::tempdir().unwrap();
    assert!(
        mainnet_mandate_ok(
            &registry(fresh.path()),
            "demo",
            false,
            "harvest",
            "{}",
            &no_leaf()
        )
        .unwrap()
    );
}

#[path = "../../tests/support/production_scan.rs"]
mod production_scan;

/// One question, one implementation. Over the production code of every
/// source file (test modules removed by brace matching, comments dropped,
/// whitespace collapsed so a call split over lines still matches):
/// - nothing outside `ever_governed` and the corridor table names
///   `corridor_executes_without_mandate*`;
/// - every `MandateRequired` match arm hands off to `ever_governed`.
#[test]
fn every_exemption_site_goes_through_ever_governed() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    production_scan::rust_files(&root, &mut files);
    let arm = regex::Regex::new(
        r"(^|[^A-Za-z_])Err\((crate::)?(error::)?Error::MandateRequired\([^()]*\)\)=>",
    )
    .unwrap();
    let corridor = regex::Regex::new(r"corridor_executes_without_mandate\w*\(").unwrap();
    let mut arms = 0;
    for f in files {
        let name = f.to_string_lossy().to_string();
        // Whole-file test modules (declared only under `#[cfg(test)]`).
        let test_file = name.ends_with("tests.rs") || name.ends_with("_test.rs");
        if test_file
            || name.ends_with("onboard/corridor.rs")
            || name.ends_with("policy/ever_governed.rs")
        {
            continue;
        }
        let src = std::fs::read_to_string(&f).unwrap();
        let code: String = production_scan::production(&src)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            !corridor.is_match(&code),
            "{name} calls the bare corridor test instead of policy::ever_governed"
        );
        for m in arm.find_iter(&code) {
            arms += 1;
            let after = &code[m.end()..(m.end() + 200).min(code.len())];
            assert!(
                after.contains("ever_governed::"),
                "{name} handles MandateRequired without policy::ever_governed: {after}"
            );
        }
    }
    assert_eq!(
        arms, 2,
        "simulate and execute are the two MandateRequired arms"
    );
}

/// The scan itself sees what it must: a split arm, a call after a test
/// module, and nothing inside one.
#[test]
fn the_scan_sees_split_arms_and_code_after_test_modules() {
    let src = "fn a() {}\n#[cfg(test)]\nmod t { fn x() { corridor_executes_without_mandate(1); } }\n\
               fn b() { match r { Err(\n  Error::MandateRequired(m)\n) => {} } \
               corridor_executes_without_mandate_label(\"swap\"); }\n";
    let code: String = production_scan::production(src)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(code.contains("Err(Error::MandateRequired(m))=>"));
    assert_eq!(code.matches("corridor_executes_without_mandate").count(), 1);
}

/// An exit or a venue position on a Safe whose limits were removed gets the same
/// plain refusal as a swap or harvest, on every path.
#[test]
fn an_exit_after_the_limits_were_removed_gets_the_plain_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    let doc = parse_global(&g1_body("veto_window")).unwrap();
    reg.activate_global(&doc).unwrap();
    reg.deactivate_global().unwrap();
    std::fs::remove_file(
        reg.global_mandate_path()
            .with_file_name("global-floor.toml"),
    )
    .unwrap();
    let redeem: CallSpec = serde_json::from_value(serde_json::json!({
        "kind": "manage_position",
        "mgmt_action": "yearn.redeem.USDC",
    }))
    .unwrap();
    assert_refused(
        corridor_exempt(&reg, "demo", &redeem, &no_leaf()),
        "mandate.removed",
    );
    assert_refused(
        execute_without_mandate(&reg, &redeem, "demo".into(), &no_leaf()),
        "mandate.removed",
    );
    let v = simulate_without_mandate(&reg, &redeem, "demo".into(), &no_leaf());
    assert_eq!(v["rule"], "mandate.removed", "{v}");
    assert_refused(
        mainnet_mandate_ok(
            &reg,
            "demo",
            false,
            "manage_position",
            r#"{"mgmt_action":"yearn.redeem.USDC"}"#,
            &no_leaf(),
        ),
        "mandate.removed",
    );
    // A fleet that never had limits: the venue action still needs them, in
    // plain words too.
    let fresh = tempfile::tempdir().unwrap();
    let fresh = registry(fresh.path());
    assert!(!corridor_exempt(&fresh, "demo", &redeem, &no_leaf()).unwrap());
    let refused = execute_without_mandate(&fresh, &redeem, "demo".into(), &no_leaf()).unwrap_err();
    assert!(matches!(refused, Error::MandateRequired(_)));
    let text = refused.to_string();
    assert!(text.starts_with("Nothing was sent."), "{text}");
    assert!(text.contains("owner page"), "{text}");
    assert!(!text.contains("machine `"), "{text}");
}

/// The fixtures are the shapes the decoders read: each names its recipient.
#[test]
fn the_fixture_leaves_decode_to_their_recipient() {
    use crate::instructions::operational::{decode_erc20, decode_fixed};
    assert_eq!(
        decode_fixed(&gas_leaf(GUARDIAN)).unwrap().recipient,
        GUARDIAN
    );
    assert_eq!(
        decode_erc20(&token_leaf(STRANGER)).unwrap().recipient,
        STRANGER
    );
}

/// A never-governed install: a gas top-up to its own operator or guardian still runs
/// with no limits, on every path.
#[test]
fn a_top_up_to_the_installs_own_keys_keeps_the_exemption() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    let call = harvest(GAS_ACTION);
    let summary = format!(r#"{{"kind":"harvest","action":"{GAS_ACTION}"}}"#);
    for key in [OPERATOR, GUARDIAN] {
        let leaf = gas_leaf(key);
        let leaf = own(Some(&leaf));
        assert!(corridor_exempt(&reg, "demo", &call, &leaf).unwrap());
        assert!(execute_without_mandate(&reg, &call, "demo".into(), &leaf).is_ok());
        let v = simulate_without_mandate(&reg, &call, "demo".into(), &leaf);
        assert_eq!(v["verdict"], "allow", "{v}");
        assert!(mainnet_mandate_ok(&reg, "demo", false, "harvest", &summary, &leaf).unwrap());
    }
}

/// A never-governed install: a transfer to anyone else needs signed limits, on every
/// path, in the words every other "limits needed" refusal uses. This is a Token
/// Transfers recipient, a custom Gas Top Up recipient, and a transfer whose recipient
/// cannot be read.
#[test]
fn a_transfer_to_anyone_else_needs_limits_on_a_never_governed_install() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    let (custom_gas, token) = (gas_leaf(STRANGER), token_leaf(STRANGER));
    let mut unreadable = token_leaf(STRANGER);
    unreadable.instruction.bitmap = alloy::primitives::U128::ZERO;
    for (action, leaf) in [
        (GAS_ACTION, own(Some(&custom_gas))),
        (TOKEN_ACTION, own(Some(&token))),
        (TOKEN_ACTION, own(Some(&unreadable))),
        (TOKEN_ACTION, own(None)),
        (GAS_ACTION, own(None)),
    ] {
        let call = harvest(action);
        assert!(
            !corridor_exempt(&reg, "demo", &call, &leaf).unwrap(),
            "{action}"
        );
        let refused = execute_without_mandate(&reg, &call, "demo".into(), &leaf).unwrap_err();
        assert!(matches!(refused, Error::MandateRequired(_)), "{refused:?}");
        let text = refused.to_string();
        assert!(text.starts_with("Nothing was sent."), "{text}");
        assert!(text.contains("limits"), "{text}");
        assert!(text.contains("owner page"), "{text}");
        let v = simulate_without_mandate(&reg, &call, "demo".into(), &leaf);
        assert_eq!(v["error"], "mandate_required", "{v}");
        assert_eq!(v["explanation"], text, "{v}");
        let summary = format!(r#"{{"kind":"harvest","action":"{action}"}}"#);
        assert!(
            !mainnet_mandate_ok(&reg, "demo", false, "harvest", &summary, &leaf).unwrap(),
            "{action}"
        );
        // With signed limits in force the gate is the mandate's, as before.
        assert!(mainnet_mandate_ok(&reg, "demo", true, "harvest", &summary, &leaf).unwrap());
    }
    // The same leaf shape under a name that is not a transfer verb is read from the
    // leaf, never from its name.
    let mut renamed = token_leaf(STRANGER);
    renamed.action = "claim_rewards".into();
    let call = harvest("venue.claim_rewards.USDC");
    assert!(!corridor_exempt(&reg, "demo", &call, &own(Some(&renamed))).unwrap());
    // A transfer named through manage_position is no way around it.
    let call = manage(TOKEN_ACTION);
    assert!(!corridor_exempt(&reg, "demo", &call, &own(Some(&token))).unwrap());
    assert!(!corridor_exempt(&reg, "demo", &transfer(), &no_leaf()).unwrap());
}

/// An install whose key is unknown does not turn every recipient into its own.
#[test]
fn a_top_up_is_not_exempt_when_the_installs_keys_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    let leaf = gas_leaf(OPERATOR);
    let unknown = Leaf {
        leaf: Some(&leaf),
        own_keys: Vec::new(),
    };
    assert!(!corridor_exempt(&reg, "demo", &harvest(GAS_ACTION), &unknown).unwrap());
}

/// The Gas Top Up with a minimum interval (eight calls), compiled from the real templates:
/// to the install's own operator or guardian it keeps the exemption on a never-governed
/// install, on every path, exactly as the two-call leaf does.
#[test]
fn a_timed_top_up_to_the_installs_own_keys_keeps_the_exemption() {
    use crate::instructions::cooldown_fixture as fx;
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    for key in [fx::OPERATOR, fx::GUARDIAN] {
        let leaf = fx::leaf_to(key);
        assert_eq!(leaf.instruction.commands.len(), 8);
        let call = harvest(&leaf.qualified_name);
        let summary = format!(r#"{{"kind":"harvest","action":"{}"}}"#, leaf.qualified_name);
        let own = Leaf {
            leaf: Some(&leaf),
            own_keys: vec![fx::OPERATOR, fx::GUARDIAN],
        };
        assert!(corridor_exempt(&reg, "demo", &call, &own).unwrap());
        assert!(execute_without_mandate(&reg, &call, "demo".into(), &own).is_ok());
        let v = simulate_without_mandate(&reg, &call, "demo".into(), &own);
        assert_eq!(v["verdict"], "allow", "{v}");
        assert!(mainnet_mandate_ok(&reg, "demo", false, "harvest", &summary, &own).unwrap());
    }
}

/// The same leaf to anyone else, or one that only resembles it, needs signed limits.
#[test]
fn a_timed_top_up_to_anyone_else_or_a_lookalike_needs_limits() {
    use crate::instructions::cooldown_fixture as fx;
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path());
    let keys = vec![fx::OPERATOR, fx::GUARDIAN];
    let custom = fx::leaf_to(STRANGER);
    assert_eq!(
        crate::instructions::operational::decode_fixed(&custom)
            .unwrap()
            .recipient,
        STRANGER
    );
    // Lookalikes of the operator's leaf: each is unreadable, so none is "to its own key".
    let own_leaf = fx::leaf_to(fx::OPERATOR);
    let mut ninth = own_leaf.clone();
    ninth
        .instruction
        .commands
        .push(own_leaf.instruction.commands[7]);
    let mut rewired = own_leaf.clone();
    let mut c = rewired.instruction.commands[4].0;
    c[5] = own_leaf.instruction.commands[2][6]; // revertIfTrue reads the committed interval
    rewired.instruction.commands[4] = c.into();
    let mut other_helper = own_leaf.clone();
    let mut c = other_helper.instruction.commands[4].0;
    c[12..].copy_from_slice(STRANGER.as_slice());
    other_helper.instruction.commands[4] = c.into();
    let mut uncommitted = own_leaf.clone();
    uncommitted.instruction.bitmap = alloy::primitives::U128::ZERO;
    // A lookalike under a name that is no transfer verb is still read from what it calls.
    let mut renamed = ninth.clone();
    renamed.action = "claim_rewards".into();
    renamed.qualified_name = "venue.claim_rewards.ETH".into();
    // The same leaf when the install's keys are unknown.
    for (name, leaf, own_keys) in [
        ("custom recipient", &custom, keys.clone()),
        ("a ninth call", &ninth, keys.clone()),
        ("rewired check", &rewired, keys.clone()),
        ("another helper", &other_helper, keys.clone()),
        ("nothing committed", &uncommitted, keys.clone()),
        ("renamed lookalike", &renamed, keys.clone()),
        ("keys unknown", &own_leaf, Vec::new()),
    ] {
        let call = harvest(&leaf.qualified_name);
        let l = Leaf {
            leaf: Some(leaf),
            own_keys,
        };
        assert!(!corridor_exempt(&reg, "demo", &call, &l).unwrap(), "{name}");
        let refused = execute_without_mandate(&reg, &call, "demo".into(), &l).unwrap_err();
        assert!(matches!(refused, Error::MandateRequired(_)), "{name}");
        let v = simulate_without_mandate(&reg, &call, "demo".into(), &l);
        assert_eq!(v["error"], "mandate_required", "{name}: {v}");
    }
}
