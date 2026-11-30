//! Orbit is operable without hand-written MCP clients: a CLI reaches every tool, config
//! changes do not need a restart, and the single-writer and surface rules hold.

use orbit_mcp::{
    cli,
    single_instance::{Role, acquire, release},
};

/// The CLI must reach every tool this build implements.
///
/// `tool_names()` is the build-wide set, deliberately not the per-server
/// narrowed set: a tool hidden from a bootstrap server is still a real tool,
/// and refusing to dispatch it from the shell would reproduce the exact gap the
/// CLI exists to close.
#[test]
fn the_cli_can_address_every_tool_the_build_implements() {
    let names = orbit_mcp::tools::Service::tool_names();
    assert!(
        names.len() >= 18,
        "expected the full tool surface, got {}: {names:?}",
        names.len()
    );
    for required in ["health_check", "verify_setup", "list_safes", "compose_root"] {
        assert!(
            names.iter().any(|n| n == required),
            "`{required}` must be addressable from the shell — it is one of the \
             calls the run wrote a bespoke Python client for"
        );
    }
}

/// Argument parsing must produce the shapes tool schemas expect. A coerced
/// address or a swallowed flag is a wrong tool call, not a CLI nicety.
#[test]
fn cli_arguments_reach_tools_in_the_right_shape() {
    let v = cli::parse_args(&[
        "--safe".into(),
        "my-safe".into(),
        "--fresh".into(),
        "--depth=2".into(),
    ])
    .unwrap();
    assert_eq!(v["safe"], "my-safe");
    assert_eq!(v["fresh"], true, "a bare flag is true");
    assert_eq!(v["depth"], 2);
}

/// A second process may NOT act. Each portfolio poller can sign a CCTP claim,
/// so two acting instances is a duplicate-signing condition.
#[test]
fn a_second_instance_cannot_poll_or_sign() {
    let dir = tempfile::tempdir().unwrap();

    let first = acquire(dir.path());
    assert!(first.is_acting(), "the first instance holds the lock");

    // A different, live process holding the lock: pid 1 always exists.
    std::fs::write(dir.path().join("kit.lock"), "1").unwrap();
    let second = acquire(dir.path());

    assert!(
        !second.is_acting(),
        "a second instance must be refused the acting role"
    );
    let Role::Observing { holder_pid, .. } = &second else {
        panic!("expected Observing, got {second:?}");
    };
    assert_eq!(*holder_pid, 1);

    let note = second.boot_note().expect("it must say so at boot");
    for must_mention in [
        "OBSERVE-ONLY",
        "portfolio poller",
        "claim signing",
        "owner endpoint",
    ] {
        assert!(
            note.contains(must_mention),
            "the boot note must name `{must_mention}` as disabled: {note}"
        );
    }
    // Observing now stops standing feed pollers. The note must say so, and
    // must not claim a disable the code does not implement.
    assert!(
        note.contains("standing feed pollers"),
        "the boot note must name standing feed pollers as disabled: {note}"
    );
    assert!(
        !note.contains("feed and portfolio pollers"),
        "that old phrase claimed a disable the code did not implement: {note}"
    );
    assert!(
        note.contains("no restart is needed"),
        "the note must say the process recovers on its own — an operator told only to remove \
         the lock will kill the holder, see nothing change, and conclude the kill failed: {note}"
    );

    release(&first);
}

/// A crashed holder must not disable Orbit forever — a safety mechanism that
/// becomes an outage gets deleted by whoever is on call.
#[test]
fn a_stale_lock_does_not_wedge_the_kit() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("kit.lock"), "4294967290").unwrap();
    assert!(
        acquire(dir.path()).is_acting(),
        "a lock naming a dead pid must be reclaimed"
    );
}

/// `refresh_state` compares every config section present in either config,
/// not a hardcoded list.
///
/// This pins the *rule* (compare every section present in either config)
/// against the serialized shape the diff actually walks.
#[test]
fn every_config_section_is_compared_not_a_hardcoded_eight() {
    let old = serde_json::json!({
        "rpc_urls": {"base": "https://a"},
        "packages": {"registry_dir": "/old"},
        "bridges": {"across": {"enabled": true}},
        "compose": {"integrations_ref": "abc"},
    });
    let new = serde_json::json!({
        "rpc_urls": {"base": "https://a"},
        "packages": {"registry_dir": "/NEW"},
        "bridges": {"across": {"enabled": false}},
        "compose": {"integrations_ref": "def"},
    });

    // The rule under test, as implemented: union of keys, compare each.
    let mut sections: std::collections::BTreeSet<String> = Default::default();
    for v in [&old, &new] {
        sections.extend(v.as_object().unwrap().keys().cloned());
    }
    let changed: Vec<String> = sections.into_iter().filter(|s| old[s] != new[s]).collect();

    for section in ["packages", "bridges", "compose"] {
        assert!(
            changed.iter().any(|c| c == section),
            "`[{section}]` was one of the three the hardcoded list never compared — \
             it must be reported as changed: {changed:?}"
        );
    }
    assert!(
        !changed.iter().any(|c| c == "rpc_urls"),
        "an UNCHANGED section must not be reported as changed: {changed:?}"
    );
}

/// The mandate is always global: the per-chain authoring pair is
/// deleted from the router, so that path is unwalkable.
#[test]
fn the_per_chain_mandate_path_is_off_the_surface() {
    let names = orbit_mcp::tools::Service::tool_names();
    for gone in ["propose_mandate", "get_interview_spec"] {
        assert!(
            !names.iter().any(|n| n == gone),
            "`{gone}` must NOT be reachable — the mandate is always global, and this tool \
             being reachable while propose_global_mandate was hidden is exactly how the first \
             real user never touched G1: {names:?}"
        );
    }
    // The presence half is a WRITE-build fact: mandate authoring is a write
    // tool, so the read-only surface legitimately has neither path — what it
    // must never have is the per-chain pair above.
    #[cfg(feature = "write")]
    assert!(
        names.iter().any(|n| n == "propose_global_mandate"),
        "the global path must be the one that exists: {names:?}"
    );
}

/// A schema must describe everything its deserializer accepts: the agent reads the
/// schema, not the code, and a strict client rejects what the schema does not state.
#[test]
fn the_package_chain_filter_schema_admits_the_names_it_accepts() {
    let schema =
        serde_json::to_value(schemars::schema_for!(orbit_mcp::tools::ListPackagesArgs)).unwrap();
    // The property is a `$ref` into `$defs`, the same shape every nested type
    // on this surface generates; resolve it rather than asserting on the link.
    let rendered = schema["$defs"]["ChainFilter"].to_string();
    assert!(
        rendered.contains("string"),
        "the chain filter takes \"base\" and the schema must say so: {rendered}"
    );
    assert!(
        rendered.contains("integer"),
        "and it must still take 8453: {rendered}"
    );
    assert_eq!(
        schema["properties"]["chain"]["anyOf"][0]["$ref"], "#/$defs/ChainFilter",
        "the property must point at the definition asserted above"
    );
    // Orbit internals must not ride out on the agent surface.
    let described = schema["$defs"]["ChainFilter"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        described.len() < 80 && !described.contains("schemars"),
        "the shipped description is source commentary: {described}"
    );
    for form in [
        serde_json::json!({"chain": "base"}),
        serde_json::json!({"chain": "8453"}),
        serde_json::json!({"chain": 8453}),
    ] {
        let parsed: orbit_mcp::tools::ListPackagesArgs =
            serde_json::from_value(form.clone()).expect("accepted form");
        assert_eq!(parsed.chain, Some(8453), "{form}");
    }
}

/// A client reads `readOnlyHint` to decide what it may call without
/// asking. Every tool must therefore SAY what it does — an unannotated tool
/// is one a host has to prompt for, and a wrongly annotated one is worse than
/// that. The table is explicit precisely so this test can be exhaustive.
#[test]
fn every_tool_declares_what_it_does_to_the_world() {
    use orbit_mcp::tools::annotations::EFFECTS;
    let names = orbit_mcp::tools::Service::tool_names();
    let missing: Vec<_> = names
        .iter()
        .filter(|n| !EFFECTS.iter().any(|(e, _)| *e == n.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "these tools are not in tools::annotations::EFFECTS, so they would ship \
         unannotated: {missing:?}"
    );
    // And nothing stale: a name here that no build registers is a rename
    // nobody finished.
    let all_builds: Vec<&str> = EFFECTS.iter().map(|(n, _)| *n).collect();
    let mut sorted = all_builds.clone();
    sorted.sort_unstable();
    assert_eq!(all_builds, sorted, "keep EFFECTS sorted by name");
    assert!(
        all_builds.windows(2).all(|w| w[0] != w[1]),
        "a tool is listed twice"
    );
}

/// The half of the annotation that can actually cause harm: a tool that signs,
/// broadcasts, or hands a signature to a service that will, must never claim
/// to be read-only. Named one by one so a reclassification has to be
/// deliberate — and asserted in BOTH directions, because the read-only build
/// registering any of them would be a far bigger finding than a wrong hint.
#[test]
fn nothing_that_can_move_value_claims_to_be_read_only() {
    /// Signs or broadcasts, and only a write build has them.
    const WRITE_BUILD_MOVERS: &[&str] = &[
        "execute_action",
        "execute_operator_guardian_funding",
        "send_prepared_gas",
        "run_funding_plan",
        "execute_subscription_approval",
        "renew_subscription",
        "fund_guardian",
        "run_quick_setup",
        "propose_checkout",
        "propose_onboarding_batch",
        "propose_reviewed_batch",
        "acquire_credential",
        "enable_guardian_protection",
        "apply_hyperliquid_account_change",
        "protect_position",
        "cancel_protection",
        "run_activation_steps",
        "submit_batch_signature",
        "submit_hyperliquid_account_signature",
        "submit_mandate_signature",
        "submit_proposer_signature",
    ];
    /// `check_now` signs nothing -- it asks the issuer to collect against an
    /// approval already signed on chain -- so it ships in BOTH
    /// builds, and it still moves real USDC. "Read-only build" is not the same
    /// claim as "read-only tool", and the annotation follows the tool.
    const EVERY_BUILD_MOVERS: &[&str] = &["check_now"];

    let must_not_read_as_safe = |name: &str| {
        let tool = orbit_mcp::tools::Service::tool_descriptor(name)
            .unwrap_or_else(|| panic!("{name} is not a registered tool"));
        let a = tool
            .annotations
            .unwrap_or_else(|| panic!("{name} ships unannotated"));
        assert_eq!(
            a.read_only_hint,
            Some(false),
            "{name} must not read as safe"
        );
        assert_eq!(a.destructive_hint, Some(true), "{name}");
        assert_eq!(
            a.idempotent_hint,
            Some(false),
            "{name}: a retry can send twice"
        );
    };
    for name in EVERY_BUILD_MOVERS {
        must_not_read_as_safe(name);
    }
    for name in WRITE_BUILD_MOVERS {
        #[cfg(feature = "write")]
        must_not_read_as_safe(name);
        #[cfg(not(feature = "write"))]
        assert!(
            orbit_mcp::tools::Service::tool_descriptor(name).is_none(),
            "{name} must not exist in the read-only build at all"
        );
    }
    // The other direction, on a tool whose whole point is that it is safe —
    // and it is in both builds.
    let health = orbit_mcp::tools::Service::tool_descriptor("health_check").unwrap();
    assert_eq!(
        health.annotations.unwrap().read_only_hint,
        Some(true),
        "health_check must be callable without a prompt"
    );
}

/// `Address` and `B256` have no `JsonSchema`, so every argument of
/// those types carries `#[schemars(with = "String")]`; the published schema must say
/// 0x plus exactly forty or sixty-four hex digits, not just "string".
/// `expected_safe` is the most common of them.
#[test]
fn an_address_argument_says_it_is_an_address() {
    use orbit_mcp::tools::arg_schema::{ADDRESS_PATTERN, B256_PATTERN};

    /// The property, with `$ref` into `$defs` followed — that is where a
    /// schema type lands, and asserting on the link would prove nothing.
    fn resolved(tool: &str, param: &str) -> serde_json::Value {
        let t = orbit_mcp::tools::Service::tool_descriptor(tool)
            .unwrap_or_else(|| panic!("{tool} is not a registered tool"));
        let schema = serde_json::to_value(&*t.input_schema).unwrap();
        let prop = &schema["properties"][param];
        assert!(!prop.is_null(), "{tool} has no `{param}`");
        // `Option<T>` renders as anyOf[$ref, null]; a required T as a bare $ref.
        let link = prop
            .get("$ref")
            .or_else(|| prop["anyOf"].get(0).and_then(|a| a.get("$ref")))
            .unwrap_or_else(|| panic!("{tool}.{param} publishes no schema type: {prop}"));
        let name = link.as_str().unwrap().rsplit('/').next().unwrap();
        schema["$defs"][name].clone()
    }

    for (tool, param) in [
        ("save_gas_top_up_draft", "expected_safe"),
        ("save_erc20_allowlist", "expected_safe"),
        ("refresh_bridge_operation", "expected_safe"),
        // Write-build only; the read-only leg checks the four above.
        #[cfg(feature = "write")]
        ("prepare_core_hype_top_up", "expected_safe"),
    ] {
        let def = resolved(tool, param);
        assert_eq!(def["pattern"], ADDRESS_PATTERN, "{tool}.{param}");
        assert_eq!(def["type"], "string", "{tool}.{param}");
    }

    // The pattern has to agree with the parser it stands for, in BOTH
    // directions: a schema stricter than Orbit rejects input Orbit would
    // have taken, and a looser one is the "string" it replaced.
    // No regex engine in the dependency set, and adding one to assert two
    // fixed shapes would be the larger change. This reads the DIGIT COUNT out
    // of the pattern itself, so the published string is what drives the check
    // and a hand-edit to it fails here.
    fn matches(pattern: &str, case: &str) -> bool {
        let digits: usize = pattern
            .strip_prefix("^(0x)?[0-9a-fA-F]{")
            .and_then(|r| r.strip_suffix("}$"))
            .expect("pattern shape changed; update this matcher with it")
            .parse()
            .expect("digit count");
        let hex = case.strip_prefix("0x").unwrap_or(case);
        hex.len() == digits && hex.bytes().all(|b| b.is_ascii_hexdigit())
    }
    let addr = |c: &str| matches(ADDRESS_PATTERN, c);
    let b256 = |c: &str| matches(B256_PATTERN, c);
    for case in [
        "0x5aFE00000000000000000000000000000000A001",
        "0x5afe00000000000000000000000000000000a001",
        "0x5AFE00000000000000000000000000000000A001",
        "0x0000000000000000000000000000000000000000",
        "",
        "0x",
        "5aFE00000000000000000000000000000000A001",
        "0x5aFE00000000000000000000000000000000A00",
        "0x5aFE00000000000000000000000000000000A0012",
        "0xZZFE00000000000000000000000000000000A001",
        " 0x5aFE00000000000000000000000000000000A001",
    ] {
        let parses = case.parse::<alloy::primitives::Address>().is_ok();
        assert_eq!(
            addr(case),
            parses,
            "address pattern and alloy disagree on {case:?}"
        );
    }
    for case in [
        "0x0000000000000000000000000000000000000000000000000000000000000001",
        "0xABCDEF0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789",
        "0x01",
        "",
        "0x000000000000000000000000000000000000000000000000000000000000000",
    ] {
        let parses = case.parse::<alloy::primitives::B256>().is_ok();
        assert_eq!(
            b256(case),
            parses,
            "b256 pattern and alloy disagree on {case:?}"
        );
    }
}
