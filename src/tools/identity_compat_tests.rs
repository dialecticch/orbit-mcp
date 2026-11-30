//! One table test per family, the shared-address case, and refusal of older shapes with the call in the one shape.
use super::*;

const SHARED: &str = "0x1111111111111111111111111111111111111111";
const OTHER: &str = "0x2222222222222222222222222222222222222222";
const MODULE: &str = "0x3333333333333333333333333333333333333333";

fn machine(chain: &str, safe: &str) -> MachineConfig {
    toml::from_str(&format!(
        "chain = \"{chain}\"\nsafe = \"{safe}\"\nmodule = \"{MODULE}\"\n"
    ))
    .unwrap()
}

/// Base and HyperEVM Safes that share one address, as they do in practice.
fn settings(dir: &std::path::Path) -> Settings {
    let mut s: Settings = toml::from_str("").unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s.machines
        .insert("base-main".into(), machine("base", SHARED));
    s.machines
        .insert("hl-main".into(), machine("hyperevm", SHARED));
    s
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(o) => o,
        other => panic!("not an object: {other}"),
    }
}

fn run(s: &Settings, tool: &str, args: Value) -> Normalized {
    normalize(|| s.clone(), tool, None, Some(&obj(args)))
}

fn checksum(a: &str) -> String {
    a.parse::<Address>().unwrap().to_checksum(None)
}

/// An older shape is refused; returns its `data`.
fn removed(n: Normalized) -> Value {
    // The refusal is answered before the tool runs.
    let e = n.refusal.expect("an older shape is refused");
    assert!(e.message.starts_with("Nothing was done"), "{}", e.message);
    let data = e.data.expect("refusal data");
    assert_eq!(data["code"], "identity_shape_removed");
    assert_eq!(data["removed_in"], REMOVED_IN);
    assert_eq!(data["retry"], true);
    data
}

#[test]
fn every_table_tool_is_in_the_family_table() {
    for tool in table_tools() {
        assert!(family(tool).is_some(), "{tool}");
    }
    // Tier A keeps its required checks: never in the table.
    for tool in [
        "present_hyperliquid_account_action",
        "apply_hyperliquid_account_change",
        "set_hyperliquid_agent_stopped",
        "protect_position",
        "cancel_protection",
    ] {
        assert!(family(tool).is_none(), "{tool} is Tier A");
    }
}

#[test]
fn flat_and_nested_resolve_the_name_and_fill_the_checks() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let n = run(&s, "get_protection_plan", json!({"safe": "hl-main"}));
    assert!(n.refusal.is_none(), "{:?}", n.refusal);
    assert_eq!(
        Value::Object(n.args.unwrap()),
        json!({"safe": "hl-main", "expected_safe": checksum(SHARED), "expected_chain_id": 999})
    );
    // Nested: the canonical form builds the same internal object as the older one.
    let canonical = run(
        &s,
        "acquire_credential",
        json!({"safe": "base-main", "revision": "0x01"}),
    );
    let older = run(
        &s,
        "acquire_credential",
        json!({"identity": {"safe": "base-main", "expected_safe": SHARED, "expected_chain_id": 8453},
               "revision": "0x01"}),
    );
    assert_eq!(
        canonical.args.unwrap()["identity"],
        json!({"safe": "base-main", "expected_safe": checksum(SHARED), "expected_chain_id": 8453})
    );
    let note = removed(older);
    assert_eq!(note["used"], "identity");
    // use_instead is the whole call: every check stated, every other argument.
    assert_eq!(
        note["use_instead"],
        json!({"safe": "base-main", "expected_safe": SHARED, "expected_chain_id": 8453,
               "revision": "0x01"})
    );
}

#[test]
fn two_safes_sharing_one_address_never_get_confused() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    // The Base Safe named with HyperEVM's chain id: refused, nothing guessed.
    let n = run(
        &s,
        "get_watchdog_settings",
        json!({"safe": "base-main", "expected_chain_id": 999}),
    );
    let e = n.refusal.expect("refused");
    assert!(
        e.message
            .starts_with("Nothing was done: \"base-main\" is set up on Base (8453), not HyperEVM (999). Pass the Safe set up on HyperEVM"),
        "{}",
        e.message
    );
    // An address with no name: refused, never resolved to either Safe.
    let n = run(
        &s,
        "get_watchdog_settings",
        json!({"expected_safe": SHARED, "expected_chain_id": 999}),
    );
    let e = n.refusal.expect("refused");
    assert!(
        e.message.contains("Name the Safe: pass `safe`"),
        "{}",
        e.message
    );
    assert_eq!(e.data.unwrap()["missing"], json!(["safe"]));
    // Both forms at once: refused.
    let n = run(
        &s,
        "enable_guardian_protection",
        json!({"safe": "hl-main", "identity": {"safe": "hl-main", "expected_safe": SHARED,
               "expected_chain_id": 999}, "revision": "0x01"}),
    );
    let e = n.refusal.expect("refused");
    assert_eq!(
        e.message,
        "Give the Safe once: either safe/expected_safe/expected_chain_id or the older `identity`, not both."
    );
    // A wrong address check refuses with the fix.
    let n = run(
        &s,
        "get_watchdog_settings",
        json!({"safe": "hl-main", "expected_safe": OTHER}),
    );
    let e = n.refusal.expect("refused");
    assert!(
        e.message.starts_with(&format!(
            "Nothing was done: the Safe named \"hl-main\" is at {}, not {}.",
            checksum(SHARED),
            checksum(OTHER)
        )),
        "{}",
        e.message
    );
    // An unknown name lists the configured ones.
    let e = run(&s, "get_watchdog_settings", json!({"safe": "nope"}))
        .refusal
        .unwrap();
    assert_eq!(
        e.message,
        "No Safe named \"nope\" is set up in Orbit. Use one of: base-main, hl-main."
    );
}

#[test]
fn scope_fills_the_module_and_checks_it_when_given() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let n = run(
        &s,
        "get_checkout_review",
        json!({"safe": "base-main", "id": null}),
    );
    assert_eq!(
        n.args.unwrap()["scope"],
        json!({"safe": "base-main", "expected_safe": checksum(SHARED), "expected_chain_id": 8453,
               "module": checksum(MODULE)})
    );
    let n = run(
        &s,
        "get_checkout_review",
        json!({"safe": "base-main", "expected_module": OTHER}),
    );
    assert_eq!(
        n.refusal.unwrap().message,
        "Nothing was done: this Safe's module changed since it was read. Read get_checkout_draft again."
    );
    let older = run(
        &s,
        "get_checkout_review",
        json!({"scope": {"safe": "base-main", "expected_safe": SHARED, "expected_chain_id": 8453,
               "module": MODULE}}),
    );
    assert_eq!(removed(older)["use_instead"]["expected_module"], MODULE);
    // get_checkout_draft: the flat `module` is the older form.
    let n = run(
        &s,
        "get_checkout_draft",
        json!({"safe": "base-main", "module": MODULE}),
    );
    assert_eq!(removed(n)["used"], "module");
    let n = run(
        &s,
        "get_checkout_draft",
        json!({"safe": "base-main", "expected_module": MODULE}),
    );
    assert_eq!(n.args.unwrap()["module"], checksum(MODULE));
    let n = run(
        &s,
        "get_checkout_draft",
        json!({"safe": "base-main", "module": MODULE, "expected_module": MODULE}),
    );
    assert!(n.refusal.unwrap().message.starts_with("Give the Safe once"));
}

#[test]
fn setup_names_the_safe_and_leaves_a_chain_only_call_alone() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    // Chain only: handed to the tool unchanged.
    let n = run(
        &s,
        "record_rpc_profile",
        json!({"chain": "base", "kind": "public"}),
    );
    assert!(n.refusal.is_none());
    assert_eq!(
        Value::Object(n.args.unwrap()),
        json!({"chain": "base", "kind": "public"})
    );
    // Named: the older and the canonical form build the same scope.
    let canonical = run(
        &s,
        "select_setup_packages",
        json!({"chain": "base", "safe": "base-main", "package_ids": []}),
    );
    let older = run(
        &s,
        "select_setup_packages",
        json!({"chain": "base", "package_ids": [], "setup_scope": {"destination_safe": "base-main",
               "expected_destination_safe": SHARED, "expected_destination_chain_id": 8453}}),
    );
    assert!(canonical.refusal.is_none(), "{:?}", canonical.refusal);
    assert_eq!(
        canonical.args.unwrap()["setup_scope"],
        json!({"destination_safe": "base-main", "expected_destination_safe": checksum(SHARED),
               "expected_destination_chain_id": 8453})
    );
    assert_eq!(
        removed(older)["use_instead"],
        json!({"chain": "base", "package_ids": [], "safe": "base-main", "expected_safe": SHARED,
               "expected_chain_id": 8453})
    );
    // The HyperEVM Safe named for Base: pointed to source_safe.
    let e = run(
        &s,
        "run_quick_setup",
        json!({"chain": "base", "safe": "hl-main"}),
    )
    .refusal
    .unwrap();
    assert_eq!(
        e.message,
        "hl-main is set up on HyperEVM. To add Base from it, pass it as source_safe."
    );
    // Named Safe, no chain: refused naming chain.
    let e = run(
        &s,
        "record_rpc_profile",
        json!({"safe": "base-main", "kind": "public"}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["missing"], json!(["chain"]));
}

#[test]
fn add_chain_context_and_set_aside_take_the_flat_names() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let canonical = run(
        &s,
        "get_add_chain_context",
        json!({"source_safe": "base-main", "chain": "mainnet"}),
    );
    assert!(canonical.refusal.is_none(), "{:?}", canonical.refusal);
    assert_eq!(
        Value::Object(canonical.args.clone().unwrap()),
        json!({"source_safe": "base-main", "expected_source_safe": checksum(SHARED),
               "expected_source_chain_id": 8453, "destination_chain": "mainnet",
               "return_to": "manage_networks"})
    );
    let older = run(
        &s,
        "get_add_chain_context",
        json!({"source_safe": "base-main", "expected_source_safe": SHARED,
               "expected_source_chain_id": 8453, "destination_chain": "mainnet",
               "return_to": "manage_networks"}),
    );
    assert_eq!(removed(older)["used"], "destination_chain");
    // A destination named on another network than `chain`.
    let e = run(
        &s,
        "get_add_chain_context",
        json!({"source_safe": "base-main", "chain": "mainnet", "safe": "hl-main"}),
    )
    .refusal
    .unwrap();
    assert!(
        e.message
            .contains("set up on HyperEVM (999), not Ethereum (1)"),
        "{}",
        e.message
    );
    // set_aside_add_chain: the older `safe` was the source.
    let older = run(
        &s,
        "set_aside_add_chain",
        json!({"safe": "base-main", "chain": "mainnet"}),
    );
    assert_eq!(
        removed(older)["use_instead"],
        json!({"source_safe": "base-main", "chain": "mainnet"})
    );
    let canonical = run(
        &s,
        "set_aside_add_chain",
        json!({"source_safe": "base-main", "chain": "mainnet"}),
    );
    assert!(canonical.refusal.is_none(), "{:?}", canonical.refusal);
    assert_eq!(
        Value::Object(canonical.args.unwrap()),
        json!({"safe": "base-main", "chain": "mainnet"})
    );
}

#[test]
fn the_bridge_pair_takes_source_safe_and_safe() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let canonical = run(
        &s,
        "get_setup_bridge_eligibility",
        json!({"source_safe": "base-main", "safe": "hl-main"}),
    );
    let older = run(
        &s,
        "get_setup_bridge_eligibility",
        json!({"source": {"safe": "base-main", "expected_safe": SHARED, "expected_chain_id": 8453},
               "destination": {"safe": "hl-main", "expected_safe": SHARED, "expected_chain_id": 999}}),
    );
    assert!(canonical.refusal.is_none(), "{:?}", canonical.refusal);
    assert_eq!(
        canonical.args.unwrap()["destination"]["expected_chain_id"],
        999
    );
    assert_eq!(
        removed(older)["use_instead"],
        json!({"source_safe": "base-main", "expected_source_safe": SHARED,
               "expected_source_chain_id": 8453, "safe": "hl-main", "expected_safe": SHARED,
               "expected_chain_id": 999})
    );
    let e = run(
        &s,
        "get_setup_bridge_eligibility",
        json!({"safe": "hl-main"}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["missing"], json!(["source_safe"]));
}

#[test]
fn a_tool_outside_the_table_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let args = json!({"safe": "anything", "identity": 1});
    let n = run(&s, "protect_position", args.clone());
    assert_eq!(Value::Object(n.args.unwrap()), args);
    assert!(n.refusal.is_none());
}

#[cfg(feature = "write")]
#[test]
fn the_published_schema_offers_only_the_canonical_fields() {
    let internal = rmcp::handler::server::tool::schema_for_type::<
        super::super::credential_tools::AcquireArgs,
    >();
    let published = Value::Object(published_schema("acquire_credential", &internal));
    // The older form is not published, and `safe` is required.
    assert!(
        published["properties"].get("identity").is_none(),
        "{published}"
    );
    assert_eq!(published["properties"]["safe"]["type"], "string");
    assert_eq!(
        published["properties"]["expected_safe"]["$ref"],
        "#/$defs/EvmAddress"
    );
    assert_eq!(
        published["$defs"]["EvmAddress"]["pattern"],
        super::super::arg_schema::ADDRESS_PATTERN
    );
    // The free mint needs no revision (accepted, ignored).
    assert_eq!(published["required"], json!(["safe"]));
    // A flat tool requires `safe` and no check.
    let internal =
        rmcp::handler::server::tool::schema_for_type::<crate::watchdog_settings::Identity>();
    let published = Value::Object(published_schema("get_watchdog_settings", &internal));
    assert_eq!(published["required"], json!(["safe"]));
}

/// The shared address, in both directions, and on the setup path.
#[test]
fn a_shared_address_is_told_apart_in_both_directions_and_in_setup() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    for (name, wrong, right) in [("base-main", 999, 8453), ("hl-main", 8453, 999)] {
        let e = run(
            &s,
            "get_watchdog_settings",
            json!({"safe": name, "expected_safe": SHARED, "expected_chain_id": wrong}),
        )
        .refusal
        .unwrap_or_else(|| panic!("{name} named with chain {wrong} must refuse"));
        assert_eq!(e.data.unwrap()["code"], "safe_chain_mismatch");
        let n = run(
            &s,
            "get_watchdog_settings",
            json!({"safe": name, "expected_safe": SHARED, "expected_chain_id": right}),
        );
        assert!(n.refusal.is_none(), "{name}: {:?}", n.refusal);
        assert_eq!(n.args.unwrap()["expected_chain_id"], right);
    }
    // Setup on HyperEVM: the HyperEVM Safe is the destination; the Base Safe
    // with the same address is pointed to source_safe; a chain id that
    // disagrees with `chain` refuses.
    let n = run(
        &s,
        "record_quick_setup_inputs",
        json!({"chain": "hyperevm", "safe": "hl-main", "signers": [], "threshold": 1}),
    );
    assert!(n.refusal.is_none(), "{:?}", n.refusal);
    assert_eq!(
        n.args.unwrap()["setup_scope"],
        json!({"destination_safe": "hl-main", "expected_destination_safe": checksum(SHARED),
               "expected_destination_chain_id": 999})
    );
    let e = run(
        &s,
        "record_quick_setup_inputs",
        json!({"chain": "hyperevm", "safe": "base-main", "signers": [], "threshold": 1}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["code"], "safe_on_another_chain");
    let e = run(
        &s,
        "record_quick_setup_inputs",
        json!({"chain": "hyperevm", "safe": "hl-main", "expected_chain_id": 8453,
               "signers": [], "threshold": 1}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["code"], "safe_chain_mismatch");
}

/// CLI help teaches the canonical fields only.
#[cfg(feature = "write")]
#[test]
fn cli_help_does_not_list_the_older_forms() {
    let tool = crate::tools::Service::tool_descriptor("acquire_credential").unwrap();
    let help = crate::tool_help::render(&tool);
    assert!(help.contains("--safe"), "{help}");
    assert!(!help.contains("--identity"), "{help}");
    assert!(!help.contains("Older form"), "{help}");
}

/// The settings drafts take an optional `expected_chain_id`. It is checked here (the drafts do not
/// take it) and never forwarded; with no check stated, the call is handed over unchanged.
#[test]
fn the_settings_drafts_take_an_optional_chain_check() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let plain = json!({"chain": "hyperevm", "safe": "hl-main", "expected_revision": "r"});
    let n = run(&s, "skip_gas_top_up", plain.clone());
    assert_eq!(Value::Object(n.args.unwrap()), plain);
    let mut checked = plain.clone();
    checked["expected_chain_id"] = json!(999);
    let n = run(&s, "skip_gas_top_up", checked);
    assert!(n.refusal.is_none(), "{:?}", n.refusal);
    assert_eq!(
        Value::Object(n.args.unwrap()),
        plain,
        "the check is not forwarded"
    );
    // The shared address on the other network: refused.
    let e = run(
        &s,
        "save_erc20_allowlist",
        json!({"chain": "base", "safe": "hl-main", "expected_chain_id": 8453, "entries": []}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["code"], "safe_chain_mismatch");
    // Chain and check disagree with no Safe named.
    let e = run(
        &s,
        "get_gas_top_up",
        json!({"chain": "base", "expected_chain_id": 999}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["code"], "safe_chain_mismatch");
    // Perp drafts: by the Safe's own network.
    let e = run(
        &s,
        "get_perp_permissions",
        json!({"safe": "base-main", "expected_chain_id": 999}),
    )
    .refusal
    .unwrap();
    assert_eq!(e.data.unwrap()["code"], "safe_chain_mismatch");
    let n = run(
        &s,
        "get_perp_permissions",
        json!({"safe": "hl-main", "expected_chain_id": 999}),
    );
    assert_eq!(Value::Object(n.args.unwrap()), json!({"safe": "hl-main"}));
}

/// The draft check resolves `chain` exactly as the draft tools do (`eth` is mainnet),
/// and fails closed when the chain cannot be resolved.
#[test]
fn the_draft_chain_check_resolves_like_the_tools_and_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let e = run(
        &s,
        "get_gas_top_up",
        json!({"chain": "eth", "expected_chain_id": 8453}),
    )
    .refusal
    .expect("eth is mainnet, not Base");
    assert_eq!(e.data.unwrap()["code"], "safe_chain_mismatch");
    let n = run(
        &s,
        "get_gas_top_up",
        json!({"chain": "eth", "expected_chain_id": 1}),
    );
    assert!(n.refusal.is_none(), "{:?}", n.refusal);
    assert_eq!(Value::Object(n.args.unwrap()), json!({"chain": "eth"}));
    let e = run(
        &s,
        "skip_erc20_allowlist",
        json!({"chain": "nowhere", "expected_chain_id": 1}),
    )
    .refusal
    .expect("an unknown chain with a stated check refuses");
    assert_eq!(e.data.unwrap()["code"], "safe_chain_unknown");
    // With no check stated an unknown chain is the tool's own answer.
    let n = run(&s, "skip_erc20_allowlist", json!({"chain": "nowhere"}));
    assert!(n.refusal.is_none());
    // Neither chain nor safe: the refusal names the fix.
    let e = run(
        &s,
        "get_perp_permissions",
        json!({"expected_chain_id": 999}),
    )
    .refusal
    .unwrap();
    assert!(e.message.contains("pass chain or safe"), "{}", e.message);
    // The shared resolver is the one the tools use.
    assert_eq!(
        crate::gas_top_up::feature_network("eth").unwrap().chain_id,
        1
    );
    assert_eq!(
        crate::gas_top_up::feature_network("op").unwrap().chain_id,
        10
    );
    assert!(crate::gas_top_up::feature_network("nowhere").is_none());
}

/// get_watchdog_settings' `restart.call_args` passes through the boundary verbatim into
/// restart_watchdog's own shape.
#[cfg(feature = "write")]
#[test]
fn the_restart_call_args_pass_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path());
    let review = crate::watchdog_restart::RestartArgs {
        identity: crate::watchdog_settings::Identity {
            safe: "hl-main".into(),
            expected_safe: SHARED.parse().unwrap(),
            expected_chain_id: 999,
        },
        expected_revision: "r1".into(),
        expected_rpc_revision: "r2".into(),
        expected_instance_id: "i".into(),
    };
    let flat = crate::watchdog_restart::flat_review(&review);
    let n = run(&s, "restart_watchdog", flat);
    assert!(n.refusal.is_none(), "{:?}", n.refusal);
    let parsed: crate::watchdog_restart::RestartArgs =
        serde_json::from_value(Value::Object(n.args.unwrap())).unwrap();
    assert_eq!(parsed.identity.safe, "hl-main");
    assert_eq!(parsed.identity.expected_chain_id, 999);
    assert_eq!(parsed.expected_instance_id, "i");
    // An older nested review shape is refused, and its use_instead is the whole working call
    // (the three revisions kept), so the retry runs.
    let nested = serde_json::to_value(&review).unwrap();
    let data = removed(run(&s, "restart_watchdog", nested));
    assert_eq!(data["use_instead"]["expected_revision"], "r1");
    assert_eq!(data["use_instead"]["expected_rpc_revision"], "r2");
    assert_eq!(data["use_instead"]["expected_instance_id"], "i");
    let retry = run(&s, "restart_watchdog", data["use_instead"].clone());
    assert!(retry.refusal.is_none(), "{:?}", retry.refusal);
    let parsed: crate::watchdog_restart::RestartArgs =
        serde_json::from_value(Value::Object(retry.args.unwrap())).unwrap();
    assert_eq!(parsed.identity.safe, "hl-main");
    assert_eq!(parsed.expected_revision, "r1");
    assert_eq!(parsed.expected_instance_id, "i");
}
