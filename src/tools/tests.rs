pub(crate) const ROOTFILE_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/uniswap-x-filler-20260617.toml"
);
use super::*;

/// Mandate-readiness decision table, every branch: the `fix` never prescribes an action the user has already completed.
#[cfg(feature = "write")]
mod cc112_mandate_verdict {
    use super::super::mandate_check_verdict;
    use crate::policy::g1_runtime::SchemaState;
    use crate::setup::CheckStatus;

    #[test]
    fn a_governed_g1_fleet_reports_the_stamp_and_prescribes_nothing() {
        let c = mandate_check_verdict(
            "demo",
            SchemaState::Global,
            None,
            Some(4),
            Some("OPEN"),
            Some("G1 v4, activated by 0xAbCd (EIP-191)".into()),
        );
        assert_eq!(c.status, CheckStatus::Ok);
        assert!(c.detail.contains("G1 v4"), "{}", c.detail);
        assert!(c.detail.contains("0xAbCd"), "signer named: {}", c.detail);
        assert!(c.fix.is_none(), "nothing to fix");
        assert!(
            !c.detail.contains("propose_global_mandate"),
            "never prescribe the completed action: {}",
            c.detail
        );
    }

    #[test]
    fn nothing_at_all_is_the_only_branch_that_prescribes_proposing() {
        let c = mandate_check_verdict(
            "demo",
            SchemaState::PerChain,
            None,
            None,
            Some("OPEN"),
            None,
        );
        assert_eq!(c.status, CheckStatus::Missing);
        assert!(
            c.detail.contains("no G1 document, no per-chain file"),
            "{}",
            c.detail
        );
        assert!(
            c.fix
                .as_ref()
                .unwrap()
                .action
                .contains("propose_global_mandate"),
            "here it IS the remedy"
        );
    }

    #[test]
    fn a_g1_document_not_covering_the_safe_asks_for_a_revision_not_a_fresh_proposal() {
        let c = mandate_check_verdict(
            "late-safe",
            SchemaState::Global,
            None,
            Some(4),
            Some("OPEN"),
            None,
        );
        assert_eq!(c.status, CheckStatus::Missing);
        assert!(c.detail.contains("G1 v4 is active"), "{}", c.detail);
        assert!(
            c.fix.as_ref().unwrap().action.contains("revision"),
            "the remedy is a covering revision: {}",
            c.fix.as_ref().unwrap().action
        );
    }

    #[test]
    fn a_mixed_fleet_names_both_sides() {
        let c = mandate_check_verdict(
            "demo",
            SchemaState::Mixed {
                on_global: vec!["a".into()],
                on_per_chain: vec!["b".into()],
            },
            Some(2),
            Some(4),
            Some("OPEN"),
            None,
        );
        assert_eq!(c.status, CheckStatus::Missing);
        // Exits still run; the fix is limits that include the new wallet, never per-chain mandate files.
        assert!(c.detail.contains("(b)"), "{}", c.detail);
        assert!(c.detail.contains("only exits run"), "{}", c.detail);
        let action = &c.fix.as_ref().unwrap().action;
        assert!(
            action.contains("Sign limits that include the new wallet"),
            "{action}"
        );
        assert!(!action.contains("per-chain"), "{action}");
        assert!(!c.detail.contains("nothing governs"), "{}", c.detail);
    }

    #[test]
    fn a_mode_invalid_per_chain_mandate_keeps_the_interview_remedy() {
        let c = mandate_check_verdict(
            "demo",
            SchemaState::PerChain,
            Some(3),
            None,
            Some("WALLED"),
            None,
        );
        assert_eq!(c.status, CheckStatus::Missing);
        assert!(c.detail.contains("v3"), "{}", c.detail);
        assert!(c.detail.contains("WALLED"), "{}", c.detail);
    }

    #[test]
    fn a_failed_mode_read_is_unverified_and_states_what_exists() {
        let c = mandate_check_verdict("demo", SchemaState::Global, None, Some(4), None, None);
        assert_eq!(c.status, CheckStatus::Unverified);
        assert!(
            c.detail.contains("G1 v4 is active"),
            "presence is a local fact: {}",
            c.detail
        );
        // Nothing exists at all: MISSING even with RPC down, since presence needs no chain.
        // verify_setup scopes this out when no paid venue package is installed.
        let c = mandate_check_verdict("demo", SchemaState::PerChain, None, None, None, None);
        assert_eq!(c.status, CheckStatus::Missing);
        assert!(c.detail.contains("no mandate exists"), "{}", c.detail);
    }
}

fn snap(ts: i64, nav: &str) -> crate::indexer::SnapshotRow {
    crate::indexer::SnapshotRow {
        machine: "m".into(),
        block: ts as u64,
        ts_unix: ts,
        nav: nav.into(),
        nav_currency: "USDC".into(),
        nav_decimals: Some(6),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
    }
}

/// A process holding no single-instance role (every one-shot `orbit-mcp <tool>` call) never promotes itself, however dead the recorded holder looks.
/// `lock_role` stays `None` unless a long-lived process recorded one; `None` means no role, never acting.
#[tokio::test]
async fn a_process_with_no_role_never_promotes_itself() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;

    // The lock names a pid that cannot be alive, so only the no-role gate prevents promotion.
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("kit.lock"), "4294967290").unwrap();

    // No `record_role`: the state `call_tool` leaves a CLI service in.
    assert!(
        !svc.reevaluate_instance_role_in(&state).await,
        "a service that never acquired a role must not promote — it will not be alive to \
         honour what the acting role promises"
    );
    assert!(
        svc.inner.lock_role.read().unwrap().is_none(),
        "and it must not have quietly recorded one either"
    );
    assert_eq!(
        std::fs::read_to_string(state.join("kit.lock")).unwrap(),
        "4294967290",
        "a process with no role must not have touched the lock at all"
    );

    // Non-vacuity: the same call from a process that recorded an observing role promotes, so the assertions above are not trivially true.
    svc.inner.feed_pollers.lock().unwrap().insert(
        ("demo".into(), "dialectic/usd-yield".into()),
        tokio::spawn(std::future::pending::<()>()),
    );
    svc.record_role(crate::single_instance::Role::Observing {
        holder_pid: 4_294_967_290,
        reason: String::new(),
    });
    assert!(
        svc.inner.feed_pollers.lock().unwrap().is_empty(),
        "an Observing process must not keep standing feed pollers — each extra \
         orbit-mcp opens its own curator sockets against the same ephemeral range"
    );
    assert!(
        svc.reevaluate_instance_role_in(&state).await,
        "an observing process whose holder is gone MUST promote — otherwise this test \
         proves only that the function returns false"
    );
    assert!(
        svc.inner.observing.read().unwrap().is_none(),
        "promotion must clear the observing report, or `health_check` keeps naming a dead \
         pid after recovery"
    );
}

/// `reevaluate_instance_role` (the public one `health_check` calls) looks at this Service's state dir, not the process-global `settings::state_dir()`.
#[tokio::test]
async fn public_reevaluate_uses_this_service_state_dir() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    std::fs::write(dir.path().join("kit.lock"), "4294967290").unwrap();
    svc.record_role(crate::single_instance::Role::Observing {
        holder_pid: 4_294_967_290,
        reason: String::new(),
    });
    assert!(
        svc.reevaluate_instance_role().await,
        "the public wrapper must consult the fixture kit.lock, not ~/.orbit"
    );
    assert!(
        svc.inner.observing.read().unwrap().is_none(),
        "promotion against this Service's state dir must clear the observing report"
    );
    // The promoted process records its own start of the acting role, so its `mcp` heartbeat window starts now.
    let since = svc
        .inner
        .acting_since
        .read()
        .unwrap()
        .expect("acting since");
    assert!((chrono::Utc::now().timestamp() - since).abs() <= 5);
}

#[cfg(feature = "write")]
#[tokio::test]
async fn setup_mandate_skip_uses_the_runners_service_registry() {
    use crate::onboard::quick_setup::{QuickSetupState, StepVerdict};
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let svc = offline_service(first.path()).await;
    let other = offline_service(second.path()).await;
    let profile = crate::policy::profile::Profile {
        intent: crate::policy::profile::Intent::Yield,
        assets: vec!["USDC".into()],
        intended_deposit: "10000".into(),
        risk: crate::policy::profile::RiskTier::Cautious,
        allow_debt: Some(true),
        no_review: false,
    };
    let mut doc =
        // Activation refuses a Safe that is not configured here; this fixture configures only `demo`.
        crate::policy::profile::derive(&profile, vec!["demo".into()], 1).unwrap();
    doc.mandate.activated_at = Some("2026-09-14T00:00:00Z".into());
    svc.pipeline().mandates.activate_global(&doc).unwrap();
    assert!(matches!(
        svc.setup_skip_decision("demo")
            .verdict_for(QuickSetupState::MandateSigned),
        Some(StepVerdict::Skipped { reason }) if reason.contains("signed global mandate already covers")
    ));
    for decision in [
        other.setup_skip_decision("demo"),
        svc.setup_skip_decision("uncovered"),
    ] {
        assert!(
            matches!(decision.verdict_for(QuickSetupState::MandateSigned), Some(StepVerdict::Skipped { reason }) if reason == crate::onboard::corridor::skip_mandate_first_sitting_reason())
        );
    }
}

/// Offline Service against a dead RPC (nothing listens on 127.0.0.1:1).
/// After a keystore is created, `refresh_state` makes the same Service sign as the operator address just created.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_keystore_created_at_runtime_signs_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;

    // `refresh_state` re-reads the config file, so it must exist; the fixture points `config_path` at it but writes nothing.
    let cfg = dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
            rootfile = ROOTFILE_FIXTURE,
        ),
    )
    .unwrap();

    // Before: no signer.
    let before = svc.signer_state();
    assert!(
        before.wallet.is_none() && before.operator_address.is_none(),
        "the fixture must start with no signer, or this test proves nothing"
    );

    // The act the user performs in the console.
    let provisioned = crate::keystore_wizard::provision(
        &dir.path().join("keys"),
        crate::keystore_wizard::parse_role(Some("operator")).unwrap(),
        Some("a-test-passphrase"),
        &cfg,
        1_756_000_000,
    )
    .expect("provision writes the keystore and wires [signer]");

    // Still nothing: nothing has reloaded yet.
    assert!(
        svc.signer_state().wallet.is_none(),
        "writing the config cannot by itself change a running Service"
    );

    let v = svc.apply_refresh().await;
    assert!(
        v["changed"]
            .as_array()
            .is_some_and(|c| c.iter().any(|s| s.as_str() == Some("signer"))),
        "the refresh must NOTICE the signer section changed: {v}"
    );
    assert!(
        !v["requires_restart"]
            .as_array()
            .is_some_and(|r| r.iter().any(|s| s.as_str() == Some("signer"))),
        "`signer` must no longer be reported as restart-only — that sentence is the bug: {v}"
    );
    assert_eq!(v["signer"]["reloaded"], true, "{v}");

    // After: the same Service signs, as the key just created.
    let after = svc.signer_state();
    assert!(after.wallet.is_some(), "the wallet must be live now");
    assert_eq!(
        after
            .operator_address
            .map(|a| format!("{a:?}").to_lowercase()),
        Some(format!("{:?}", provisioned.address).to_lowercase()),
        "the live signer must be the key just provisioned, not merely SOME key"
    );
    let pipeline = svc.pipeline_snapshot();
    assert!(
        pipeline.wallet.is_some(),
        "execution must receive the live wallet"
    );
    assert_eq!(pipeline.operator, Some(provisioned.address));
    svc.apply_refresh().await;
    assert_eq!(svc.pipeline_snapshot().operator, Some(provisioned.address));
}

/// A config reload that fails to deserialize never leaks the offending value (RPC key included): the log keeps the host (`redact::url`), the JSON `"error"` field keeps no URLs (`redact::no_urls`).
#[tokio::test]
async fn refresh_state_names_no_endpoint_in_an_invalid_configs_error() {
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
        type Writer = Buf;
        fn make_writer(&'a self) -> Buf {
            self.clone()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;

    // `rpc_urls` assigned a flat string instead of a table: valid TOML, wrong shape; the type-mismatch error quotes the string back, fake key included.
    std::fs::write(
        dir.path().join("config.toml"),
        format!(
            r#"
rpc_urls = "https://mainnet.example.invalid/v2/SECRETKEY1234567890"

[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
            rootfile = ROOTFILE_FIXTURE,
        ),
    )
    .unwrap();

    let buf = Buf(Arc::new(Mutex::new(Vec::new())));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let v = {
        let _guard = tracing::subscriber::set_default(subscriber);
        // A control event proves the capture is live; silence must not pass as absence.
        tracing::warn!("refresh-capture-control");
        svc.apply_refresh().await
    };
    let captured = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        captured.contains("refresh-capture-control"),
        "the subscriber captured nothing — the test would be vacuous: {captured:?}"
    );

    assert_eq!(v["config"], "invalid_kept_previous", "{v}");
    let error = v["error"].as_str().unwrap_or_default();
    assert!(!error.is_empty(), "the failure disappeared: {v}");
    assert!(
        !error.contains("SECRETKEY1234567890"),
        "key leaked in the JSON error: {error}"
    );
    assert!(
        !error.contains("example.invalid"),
        "host leaked in the JSON error: {error}"
    );
    assert!(
        !error.contains("://"),
        "a URL reached the agent in the JSON error: {error}"
    );

    assert!(
        captured.contains("new config invalid"),
        "the warn log disappeared: {captured}"
    );
    assert!(
        !captured.contains("SECRETKEY1234567890"),
        "key leaked in the log: {captured}"
    );
}

/// Claude Code cuts every MCP tool description at 2048 characters; every shipped description stays under that limit.
#[test]
fn every_tool_description_fits_the_host_limit() {
    const HOST_LIMIT: usize = 2048;
    let over: Vec<(String, usize)> = Service::tool_names()
        .into_iter()
        .filter_map(|name| {
            let len = Service::tool_descriptor(&name)?
                .description
                .map(|d| d.chars().count())
                .unwrap_or(0);
            (len >= HOST_LIMIT).then_some((name, len))
        })
        .collect();
    assert!(
        over.is_empty(),
        "descriptions at or over {HOST_LIMIT} characters: {over:?}"
    );
}

/// No user-facing surface may claim `[signer]` is restart-only.
/// Scans every shipped tool description for the class ("restart the server", "(create_operator_keystore, restart)", `[signer]` inside a restart list) rather than one wording.
#[test]
fn no_tool_description_says_the_signer_needs_a_restart() {
    let mut offenders: Vec<String> = Vec::new();
    for name in Service::tool_names() {
        let Some(d) = Service::tool_descriptor(&name) else {
            continue;
        };
        let lower = d
            .description
            .clone()
            .unwrap_or_default()
            .to_string()
            .to_lowercase();
        // Only descriptions that mention both; restarts for the watchdog or self_update, or [signer] alone, are fine.
        if !lower.contains("[signer]") || !lower.contains("restart") {
            continue;
        }
        // Honest sentences say the signer needs no restart; dishonest ones list it among sections that do.
        let claims_no_restart = lower.contains("without a restart")
            || lower.contains("no restart")
            || lower.contains("not among them");
        if !claims_no_restart {
            offenders.push(name.clone());
        }
    }
    assert!(
        offenders.is_empty(),
        "these tool descriptions still tie `[signer]` to a restart: {offenders:?} — the \
         signer hot-reloads, and a description that outlived its behaviour is the next \
         reader's false premise"
    );

    // Non-vacuity: at least one description discusses both, and the offender rule fires on a string shaped like the bug.
    let examined = Service::tool_names()
        .iter()
        .filter_map(|n| Service::tool_descriptor(n))
        .filter(|d| {
            let l = d
                .description
                .clone()
                .unwrap_or_default()
                .to_string()
                .to_lowercase();
            l.contains("[signer]") && l.contains("restart")
        })
        .count();
    assert!(
        examined > 0,
        "no description mentions both `[signer]` and a restart, so this test asserted \
         nothing — the surface moved and the guard stopped watching it"
    );
    let bug = "which sections still need a restart ([signer]/[owner]/[tenderly])";
    let l = bug.to_lowercase();
    assert!(
        l.contains("[signer]")
            && l.contains("restart")
            && !(l.contains("without a restart")
                || l.contains("no restart")
                || l.contains("not among them")),
        "the original defective sentence must be one this rule REJECTS, or the rule is \
         shaped to pass rather than to catch"
    );
}

/// Package installation must not imply authorization for a separate payment.
#[test]
fn install_description_says_the_key_is_free_and_set_up_by_itself() {
    // No quote, no approval; nothing is paid.
    let d = Service::tool_descriptor("install_package").unwrap();
    let text = d.description.unwrap().to_string();
    assert!(text.contains("free package-access key by itself"), "{text}");
    assert!(text.contains("nothing is paid"), "{text}");
    for gone in [
        "get_credential_quote",
        "WETH",
        "explicit approval of that revision",
        "1.00 USDC",
    ] {
        assert!(!text.contains(gone), "{gone}: {text}");
    }
}

#[test]
fn an_unchanged_root_is_never_a_root_update() {
    use alloy::primitives::B256;
    let live = B256::repeat_byte(1);
    assert!(super::compose_tools::root_unchanged(live, live));
    assert!(!super::compose_tools::root_unchanged(
        live,
        B256::repeat_byte(2)
    ));
    assert!(
        !super::compose_tools::root_unchanged(B256::ZERO, B256::ZERO),
        "zero is installation"
    );
}

#[test]
fn the_unchanged_root_answer_says_settings_only_or_nothing_to_sign() {
    let empty = crate::onboard::PlannedCalls {
        module_refusal: None,
        calls: vec![],
        covered: vec![],
        notes: vec![],
        dropped: vec![],
        nothing_to_do: true,
        aggregator_conflicts: vec![],
        cooldown_choice_needed: false,
        cooldown_unreadable: false,
    };
    let nothing = super::compose_tools::settings_only_answer(
        "0x01",
        alloy::primitives::Address::repeat_byte(2),
        &empty,
    );
    assert_eq!(nothing["root_unchanged"], true);
    assert_eq!(nothing["settings_only"], false);
    assert!(
        nothing["message"]
            .as_str()
            .unwrap()
            .contains("nothing for you to sign")
    );
    // `PlannedCalls` derives only `Debug`; build the second value directly.
    let missing = crate::onboard::PlannedCalls {
        module_refusal: None,
        calls: vec![crate::owner_tx::OwnerCall {
            to: alloy::primitives::Address::repeat_byte(2),
            sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
            args: vec![],
            summary: "Price route for USDC".into(),
        }],
        covered: vec![],
        notes: vec![],
        dropped: vec![],
        nothing_to_do: false,
        aggregator_conflicts: vec![],
        cooldown_choice_needed: false,
        cooldown_unreadable: false,
    };
    let settings = super::compose_tools::settings_only_answer(
        "0x01",
        alloy::primitives::Address::repeat_byte(2),
        &missing,
    );
    assert_eq!(settings["settings_only"], true);
    assert_eq!(settings["settings"][0], "Price route for USDC");
    assert_eq!(settings["next_action"]["tool"], "update_checkout_draft");
    assert!(
        settings["message"]
            .as_str()
            .unwrap()
            .contains("permissions stay the same")
    );
    for v in [&nothing, &settings] {
        let text = v["message"].as_str().unwrap();
        assert!(!text.contains("owners"), "speaks to you: {text}");
    }
}

/// A settings-only review never carries a root setter, whatever the
/// requirement planner hands it.
#[test]
fn a_settings_only_review_never_carries_a_root_setter() {
    let call = |sig: &str| crate::owner_tx::OwnerCall {
        to: alloy::primitives::Address::repeat_byte(2),
        sig: sig.into(),
        args: vec![],
        summary: String::new(),
    };
    assert!(
        super::compose_tools::refuse_root_setter(&[call(
            "setFeedRoute(address,address,uint256,address,uint256)"
        )])
        .is_ok()
    );
    assert!(
        super::compose_tools::refuse_root_setter(&[
            call("setFeedRoute(address,address,uint256,address,uint256)"),
            call("setAllowedInstrRoot(bytes32)"),
        ])
        .is_err()
    );
}

/// "Settings only. Your permissions stay the same." is shown only when every call is on the allowlist of calls proven not to widen authority (price routes and their staleness); anything else drops it and says what changes.
#[test]
fn only_allowlisted_settings_keep_the_settings_only_label() {
    let call = |sig: &str| crate::owner_tx::OwnerCall {
        to: alloy::primitives::Address::repeat_byte(2),
        sig: sig.into(),
        args: vec![],
        summary: String::new(),
    };
    let planned = |calls| crate::onboard::PlannedCalls {
        module_refusal: None,
        calls,
        covered: vec![],
        notes: vec![],
        dropped: vec![],
        aggregator_conflicts: vec![],
        nothing_to_do: false,
        cooldown_choice_needed: false,
        cooldown_unreadable: false,
    };
    let allowed = [
        "setFeedRoute(address,address,uint256,address,uint256)",
        "setFeedRoute(address,address,uint256)",
        "setFeedStaleThreshold(address,uint256)",
    ];
    let calls: Vec<_> = allowed.iter().map(|s| call(s)).collect();
    assert!(
        super::compose_tools::authority_change_sentences(
            &calls,
            alloy::primitives::Address::repeat_byte(2)
        )
        .is_empty()
    );
    let plain = super::compose_tools::settings_only_answer(
        "0x1",
        alloy::primitives::Address::repeat_byte(2),
        &planned(calls.clone()),
    );
    assert!(
        plain["message"]
            .as_str()
            .unwrap()
            .starts_with("Your permissions stay the same.")
    );
    assert_eq!(plain["authority_changes"], serde_json::json!([]));

    // One row per setter class: each drops the label and says what it does.
    let classes: &[(&str, &str)] = &[
        ("addOperator(address)", "Adds a helper role on this Safe."),
        (
            "removeOperator(address)",
            "Removes a helper role from this Safe.",
        ),
        ("addGuardian(address)", "Adds a guardian role on this Safe."),
        (
            "removeGuardian(address)",
            "Removes a guardian role from this Safe.",
        ),
        (
            "addRecipient(uint256,address)",
            "Adds an address your agent may send funds to.",
        ),
        (
            "removeRecipient(uint256,address)",
            "Removes an address your agent could send funds to.",
        ),
        (
            "setSwapperTargets(uint16,address,address)",
            "Changes which swap services your agent may use.",
        ),
        (
            "enableModule(address)",
            "Connects the module your agent works through to your Safe.",
        ),
        (
            "setFallbackHandler(address)",
            "Changes how your Safe handles some signature checks.",
        ),
        (
            "setMaxSwapLossBps(uint256)",
            "Changes a risk limit for your agent.",
        ),
        (
            "setMaxBridgeLossBps(uint16,uint256)",
            "Changes a risk limit for your agent.",
        ),
        (
            "setMaxPositionIncreaseLossBps(uint256)",
            "Changes a risk limit for your agent.",
        ),
        (
            "setSwapCooldownDuration(uint256)",
            "Changes a risk limit for your agent.",
        ),
        (
            "setOperatingMode(uint8)",
            "Changes how your agent is allowed to operate.",
        ),
        ("pause()", "Pauses or resumes your agent."),
        ("unpauseFor(address)", "Pauses or resumes your agent."),
        (
            "setAccountingCurrency(address)",
            "Changes the currency your Safe's value is measured in.",
        ),
        (
            "clearFeedRoute(address)",
            "Removes a price source your limits rely on.",
        ),
        ("setAllowedInstrRoot(bytes32)", "Changes your permissions."),
        // A package-declared setter, a look-alike of an allowlisted name, and
        // anything new: fail closed.
        (
            "someFutureSetter(uint256)",
            super::compose_tools::OTHER_CHANGE,
        ),
        (
            "setFeedRouteAndRecipient(address,address)",
            super::compose_tools::OTHER_CHANGE,
        ),
        ("setFeedRoute(address)", super::compose_tools::OTHER_CHANGE),
    ];
    for (sig, sentence) in classes {
        let calls = vec![calls[0].clone(), call(sig)];
        assert_eq!(
            super::compose_tools::authority_change_sentences(
                &calls,
                alloy::primitives::Address::repeat_byte(2)
            ),
            vec![sentence.to_string()],
            "{sig}"
        );
        let answer = super::compose_tools::settings_only_answer(
            "0x1",
            alloy::primitives::Address::repeat_byte(2),
            &planned(calls),
        );
        let message = answer["message"].as_str().unwrap();
        assert!(
            !message.contains("permissions stay the same"),
            "{sig}: {message}"
        );
        assert!(message.contains(sentence), "{sig}: {message}");
        assert!(!message.contains("0x"), "{sig}: {message}");
    }
    // The same sentence is said once, with how many calls it stands for, so the list never reads as fewer changes than the batch makes.
    assert_eq!(
        super::compose_tools::authority_change_sentences(
            &[
                call("setMaxSwapLossBps(uint256)"),
                call("setSwapCooldownDuration(uint256)"),
                call("addRecipient(uint256,address)"),
            ],
            alloy::primitives::Address::repeat_byte(2)
        ),
        vec![
            "Changes a risk limit for your agent (2 changes).".to_string(),
            "Adds an address your agent may send funds to.".to_string(),
        ]
    );
    // An allowlisted signature aimed at anything other than this Safe's module is not a price setting.
    for sig in allowed {
        let mut elsewhere = call(sig);
        elsewhere.to = alloy::primitives::Address::repeat_byte(9);
        assert_eq!(
            super::compose_tools::authority_change_sentences(
                &[elsewhere.clone()],
                alloy::primitives::Address::repeat_byte(2)
            ),
            vec![super::compose_tools::OTHER_CHANGE.to_string()],
            "{sig}"
        );
        let answer = super::compose_tools::settings_only_answer(
            "0x1",
            alloy::primitives::Address::repeat_byte(2),
            &planned(vec![elsewhere]),
        );
        assert!(
            !answer["message"]
                .as_str()
                .unwrap()
                .contains("permissions stay the same"),
            "{sig}"
        );
    }
}

/// Another Orbit process changing the Safes on disk is picked up without a restart; an unchanged file reloads nothing.
#[tokio::test]
async fn another_process_changing_the_safes_is_picked_up_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    // No file at the config path: nothing to compare, nothing reloaded.
    assert!(svc.refresh_if_config_changed_on_disk().await.is_none());
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
    assert!(svc.refresh_if_config_changed_on_disk().await.is_none());
    let mut changed = svc.settings();
    changed.machines.get_mut("demo").unwrap().rootfile = None;
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&changed).unwrap(),
    )
    .unwrap();
    let report = svc
        .refresh_if_config_changed_on_disk()
        .await
        .expect("reloaded");
    assert_ne!(report["config"], "invalid_kept_previous", "{report}");
    assert!(svc.settings().machines["demo"].rootfile.is_none());
    // An invalid file keeps the loaded settings and says so.
    std::fs::write(svc.settings().config_path(), "[safes.demo\nnot toml").unwrap();
    let report = svc
        .refresh_if_config_changed_on_disk()
        .await
        .expect("an invalid file is reported");
    assert_eq!(report["config"], "invalid_kept_previous", "{report}");
    assert!(svc.settings().machines.contains_key("demo"));
}

pub(crate) async fn offline_service(dir: &std::path::Path) -> Service {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        rootfile = ROOTFILE_FIXTURE,
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    // The Service's own state dir; otherwise the mandate resolvers fall back to the process-global `~/.orbit`.
    settings.state_dir = Some(dir.to_path_buf());
    // The owner token file defaults to `<real state dir>/owner-token` at deserialize time (a serde default), so it is declared here like the db and audit paths.
    settings.owner.token_file = dir.join("owner-token");
    // The config file an edit (configure_safe, complete_migration) writes back to; never the developer's real one.
    settings.config_path = Some(dir.join("config.toml"));
    assert_hermetic(&settings, dir);
    Service::new(settings).await.unwrap()
}

#[cfg(feature = "write")]
pub(crate) fn tool_text(res: &CallToolResult) -> String {
    res.content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
        .expect("text content")
}

pub(crate) fn fixture_setup_scope(svc: &Service) -> crate::onboard::setup_scope::Scope {
    use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
    let settings = svc.settings();
    let cfg = &settings.machines["demo"];
    Store::new(settings.state_dir().join("quick-setup"))
        .put(&Receipt {
            chain: cfg.chain.clone(),
            state: QuickSetupState::SafeDeployed,
            predicted: Some(cfg.safe),
            actual: Some(cfg.safe),
            inputs: None,
            expected_owners: None,
            detail: Default::default(),
        })
        .unwrap();
    crate::onboard::setup_scope::for_configured(&settings, &cfg.chain, "demo").unwrap()
}

/// `offline_service` with the settings adjusted before the Service is built, for tests whose subject is a config section.
/// The hermeticity assertion still runs.
pub(crate) async fn offline_service_with(
    dir: &std::path::Path,
    edit: impl FnOnce(&mut crate::settings::Settings),
) -> Service {
    let base = offline_service(dir).await;
    let mut settings = base.settings();
    edit(&mut settings);
    assert_hermetic(&settings, dir);
    Service::new(settings).await.unwrap()
}

/// Every path a fixture Service resolves lies under the fixture dir.
/// Known resolvers are checked by name; unlisted ones are caught by `scripts/state-dir-isolation.sh`.
fn assert_hermetic(settings: &crate::settings::Settings, dir: &std::path::Path) {
    let inside = |label: &str, p: &std::path::Path| {
        assert!(
            p.starts_with(dir),
            "fixture leak: {label} resolves to {} — outside the fixture dir {}",
            p.display(),
            dir.display()
        );
    };
    inside("state_dir", &settings.state_dir());
    inside("registry_dir", &settings.registry_dir());
    inside("credentials_dir", &settings.credentials_dir());
    inside("audit_log", &settings.mcp.audit_log);
    inside("position_index_db", &settings.mcp.position_index_db);
    inside("owner.token_file", &settings.owner.token_file);
    inside("config_path", &settings.config_path());
}

/// RPC failure with a cached snapshot serves the snapshot (with a warning and data age) for both fresh=false and fresh=true; without a snapshot it errors.
#[tokio::test]
async fn get_portfolio_degrades_to_snapshot_on_rpc_failure() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;

    // No snapshot: dead RPC is a hard error, and no endpoint reaches the agent.
    let err = svc.portfolio_for("demo", false).await.unwrap_err();
    assert!(
        !err.message.contains("://"),
        "no endpoint in the error: {}",
        err.message
    );

    let now = chrono::Utc::now().timestamp();
    let guardrails = crate::portfolio::Guardrails {
        operating_mode: "OPEN".into(),
        paused: false,
        suspended: false,
        max_swap_loss_bps: 30,
        max_pos_increase_loss_bps: 50,
        max_pos_decrease_loss_bps: 50,
        instr_cooldown_s: Some(0),
        root: "0xabc".into(),
        root_matches_local_rootfile: crate::portfolio::RootMatch::Known(true),
    };
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 100,
            ts_unix: now - 120,
            nav: "42.00".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: serde_json::to_string(&guardrails).unwrap(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        })
        .unwrap();

    // fresh=false: cache is served directly (no live read attempted).
    let doc = svc
        .portfolio_for("demo", false)
        .await
        .expect("cached serve");
    assert_eq!(doc.nav.amount, "42.00");
    assert!(doc.data_age_seconds >= 120);

    // fresh=true: the live read fails against the dead RPC and degrades to the snapshot with an explicit warning.
    let doc = svc
        .portfolio_for("demo", true)
        .await
        .expect("fresh must degrade");
    assert_eq!(doc.nav.amount, "42.00");
    assert!(doc.data_age_seconds >= 120);
    assert!(
        doc.warnings
            .iter()
            .any(|w| w.starts_with("Showing your last saved balances from ")),
        "degradation warning missing: {:?}",
        doc.warnings
    );
    assert!(
        doc.warnings.iter().all(|w| !w.contains("://")
            && !w.contains("127.0.0.1")
            && !w.contains("data_age_seconds")),
        "no endpoint or field name reaches the agent or the owner: {:?}",
        doc.warnings
    );
}

/// Machine echo: explicit vs default_context resolution.
#[tokio::test]
async fn machine_source_reflects_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    assert_eq!(
        svc.resolve_machine(Some("demo".into())).unwrap(),
        ("demo".to_string(), "explicit")
    );
    assert_eq!(
        svc.resolve_machine(None).unwrap(),
        ("demo".to_string(), "default_context")
    );
    // …and the stamp helper injects both fields into object results.
    let stamped: serde_json::Value = serde_json::from_str(&Service::stamped(
        &serde_json::json!({"x": 1}),
        "demo",
        "default_context",
    ))
    .unwrap();
    assert_eq!(stamped["safe"], "demo");
    assert_eq!(stamped["safe_source"], "default_context");
    assert_eq!(stamped["x"], 1);
}

/// A recorded `PositionManaged` event makes the position known, and a rooted Safe's setup facts do not change because of it.
#[tokio::test]
async fn a_recorded_position_is_listed_and_rooted_setup_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let text = |res: &CallToolResult| -> serde_json::Value {
        match &res.content[0].raw {
            rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
            _ => panic!("expected text"),
        }
    };
    let before_facts = svc.onboarding_facts("demo").await;
    let empty = svc
        .list_known_positions(Parameters(MachineArg { machine: None }))
        .await
        .unwrap();
    let empty = text(&empty);
    assert_eq!(empty["result"], serde_json::json!([]));
    assert!(
        empty["evm_positions_note"]
            .as_str()
            .is_some_and(|n| !n.is_empty()),
        "an empty list says why: {empty}"
    );

    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_event(&crate::indexer::EventRow {
            machine: "demo".into(),
            block: 100,
            tx_hash: "0x01".into(),
            log_index: 0,
            kind: "PositionManaged".into(),
            initiator: "agent".into(),
            payload_json: serde_json::json!({
                "with_valuation": true,
                "with_accounting_checks": true,
                "position_id": "123",
                "value": "1000000",
            })
            .to_string(),
            ts_unix: Some(1_800_000_000),
        })
        .unwrap();
    let res = svc
        .list_known_positions(Parameters(MachineArg { machine: None }))
        .await
        .unwrap();
    let v = text(&res);
    let rows = v["result"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{v}");
    assert_eq!(rows[0]["position_id"], "123");
    assert_eq!(rows[0]["last_value"], "1000000");
    assert_eq!(rows[0]["last_block"], 100);
    assert!(v.get("evm_positions_note").is_none(), "{v}");

    let after_facts = svc.onboarding_facts("demo").await;
    assert_eq!(after_facts.scope, before_facts.scope);
    assert_eq!(
        after_facts.holdings_to_choose,
        before_facts.holdings_to_choose
    );
    assert_eq!(after_facts.discovery, before_facts.discovery);

    // The raw value says what it is.
    assert_eq!(rows[0]["last_value_unit"], "raw accounting-currency units");

    // Once every position has been exited, the note must not claim nothing was ever recorded.
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_event(&crate::indexer::EventRow {
            machine: "demo".into(),
            block: 110,
            tx_hash: "0x02".into(),
            log_index: 0,
            kind: "PositionManaged".into(),
            initiator: "agent".into(),
            payload_json: serde_json::json!({
                "with_valuation": true,
                "with_accounting_checks": true,
                "position_id": "123",
                "value": "0",
            })
            .to_string(),
            ts_unix: None,
        })
        .unwrap();
    let exited = text(
        &svc.list_known_positions(Parameters(MachineArg { machine: None }))
            .await
            .unwrap(),
    );
    assert_eq!(exited["result"], serde_json::json!([]));
    let note = exited["evm_positions_note"].as_str().unwrap_or_default();
    assert!(
        note.contains("No open positions") && !note.contains("not recorded any"),
        "{exited}"
    );
}

#[tokio::test]
async fn verify_setup_offline_is_unverified_not_missing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let res = svc
        .verify_setup(Parameters(VerifySetupArgs {
            machine: Some("demo".into()),
        }))
        .await
        .unwrap();
    let text = match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => t.text.clone(),
        _ => panic!("expected text"),
    };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["ready"], false);
    assert!(v["note"].as_str().unwrap().contains("could not verify"));
    for c in v["checks"].as_array().unwrap() {
        let req = c["requirement"].as_str().unwrap();
        // Mandate presence is a local-disk fact (not an RPC read), so it can be missing.
        let can_be_missing = req == "mandate_active";
        assert!(
            c["status"] != "missing" || can_be_missing,
            "offline check {} must not be missing",
            req
        );
    }
    assert_eq!(v["safe"], "demo");
}

#[cfg(feature = "write")]
#[tokio::test]
async fn verify_setup_does_not_prescribe_a_mandate_for_corridor_ops() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let res = svc
        .verify_setup(Parameters(VerifySetupArgs {
            machine: Some("demo".into()),
        }))
        .await
        .unwrap();
    let text = match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => t.text.clone(),
        _ => panic!("expected text"),
    };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mc = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["requirement"] == "mandate_active")
        .expect("mandate check present");
    // Corridor-only (no paid yield/borrow): a missing mandate is out of scope, so the free working kit is not sent to propose_global_mandate.
    assert_eq!(mc["status"], "missing");
    let scoped = mc["out_of_scope"].as_str().unwrap_or("");
    assert!(
        scoped.contains("do not require a mandate") || scoped.contains("approve/transfer"),
        "{mc}"
    );
    assert!(
        mc.get("fix").is_none() || mc["fix"].is_null(),
        "must not prescribe propose_global_mandate for corridor ops: {mc}"
    );
}

/// With this Safe's first setup approval prepared, `verify_setup` points to it instead of asking for
/// a second one. An approval for another module does not count.
#[cfg(feature = "write")]
#[tokio::test]
async fn verify_setup_points_to_a_first_setup_already_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service_with(dir.path(), |s| {
        s.machines.get_mut("demo").unwrap().rootfile = None;
    })
    .await;
    let cfg = svc.settings().machines["demo"].clone();
    let verify = || async {
        let res = svc
            .verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap();
        serde_json::from_str::<serde_json::Value>(&tool_text(&res)).unwrap()
    };
    let prepared = crate::setup::SETUP_APPROVAL_PREPARED;

    let v = verify().await;
    assert!(v["unrooted"].is_object(), "{v}");
    assert_ne!(v["note"], prepared, "nothing is prepared yet: {v}");

    let other = alloy::primitives::Address::repeat_byte(9);
    crate::tools::finalize_setup::write_test_setup_binding(dir.path(), "demo", &cfg, other);
    let v = verify().await;
    assert_ne!(v["note"], prepared, "another module's approval: {v}");

    crate::tools::finalize_setup::write_test_setup_binding(dir.path(), "demo", &cfg, cfg.module);
    let v = verify().await;
    assert_eq!(v["ready"], false);
    assert_eq!(v["note"], prepared, "{v}");
    assert_eq!(v["instructions"], serde_json::json!([prepared]));
    assert_eq!(v["unrooted"]["setup_approval_prepared"], true);
}

#[tokio::test]
async fn verify_setup_all_machines_when_omitted() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let res = svc
        .verify_setup(Parameters(VerifySetupArgs { machine: None }))
        .await
        .unwrap();
    let text = match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => t.text.clone(),
        _ => panic!("expected text"),
    };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["ready"], false);
    assert_eq!(v["reports"].as_array().unwrap().len(), 1); // offline_service has one machine
}

#[test]
fn bucket_last_keeps_final_sample_per_bucket() {
    // bucket = 100s; ts 10,50,90 in bucket 0; 110,150 in bucket 1; 250 in bucket 2
    let rows = vec![
        snap(10, "a"),
        snap(50, "b"),
        snap(90, "c"),
        snap(110, "d"),
        snap(150, "e"),
        snap(250, "f"),
    ];
    let out = bucket_last(rows, 100);
    assert_eq!(
        out.iter().map(|r| r.nav.as_str()).collect::<Vec<_>>(),
        vec!["c", "e", "f"]
    );
}

/// These three tools must be listed in `tools/list` on the read-write build; a feature-gate mistake fails here by name.
#[cfg(feature = "write")]
#[tokio::test(flavor = "multi_thread")]
async fn the_read_write_build_lists_the_guide_and_gas_route_tools() {
    // The list a connected host receives (the filtered router), not the
    // combined one.
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service_with(dir.path(), |_| {}).await;
    let names = svc.offered_tool_names();
    for tool in ["get_guide", "prepare_gas_route", "get_gas_send_status"] {
        assert!(names.iter().any(|n| n == tool), "{tool} is not offered");
    }
}

#[test]
fn parse_ts_accepts_unix_and_rfc3339() {
    assert_eq!(parse_ts_arg("1751882460").unwrap(), 1_751_882_460);
    assert_eq!(parse_ts_arg("2026-07-07T10:41:00Z").unwrap(), 1_783_420_860);
    assert!(parse_ts_arg("yesterday").is_err());
}

/// Every name in the bootstrap allowlist must be a real tool.
/// `router_for` drops names it does not find, so a stale entry would silently shrink the bootstrap surface.
#[test]
fn the_unrooted_allowlist_names_only_tools_that_exist() {
    let all: std::collections::BTreeSet<String> = Service::combined_router()
        .list_all()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    let stale: Vec<&&str> = Service::UNROOTED_TOOLS
        .iter()
        .filter(|n| !all.contains(**n))
        .collect();
    assert!(
        stale.is_empty(),
        "UNROOTED_TOOLS names tools this build does not have: {stale:?} — the bootstrap \
         surface silently loses them. Remove the entry, or restore the tool."
    );
}

#[test]
fn tool_surface_matches_build() {
    let router = Service::combined_router();
    let mut names: Vec<String> = router
        .list_all()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    let mut expected = vec![
        "get_add_chain_context",
        "set_aside_add_chain",
        "get_gas_top_up",
        "save_gas_top_up_draft",
        "skip_gas_top_up",
        "get_erc20_allowlist",
        "get_token_info",
        "get_perp_permissions",
        "get_perp_market_data",
        "search_perp_markets",
        "save_perp_markets",
        "skip_perp_markets",
        "save_erc20_allowlist",
        "skip_erc20_allowlist",
        "get_balances",
        "get_billing_status",
        "check_now",
        // The receipt read (both builds; the checkout tools are write-only).
        "get_receipt",
        // Re-check a paused network on demand.
        "recheck_network_pause",
        "configure_safe",
        "record_access_code",
        "record_terms_reply",
        "record_onboarding_surface",
        "record_rpc_profile",
        "record_quick_setup_inputs",
        "present_subscription_quote",
        "confirm_subscription",
        "record_working_kit_step",
        "prepare_watchdog",
        "get_confirmation",
        "get_context",
        "complete_migration",
        "export_module_state",
        "generate_migration",
        "generate_onboarding_batch",
        "get_history",
        "get_guide",
        "get_market_context",
        "get_package",
        "audit_package",
        "compose_root",
        "self_update",
        "package_health",
        "get_package_prices",
        "get_oracle_price",
        "get_portfolio",
        "get_position_value",
        "health_check",
        "install_package",
        "list_actions",
        "list_executions",
        "add_owner_target",
        "list_owner_targets",
        "remove_owner_target",
        "list_incomplete_operations",
        "list_operations",
        "list_known_positions",
        "list_safes",
        "get_onboarding_status",
        "list_packages",
        "preview_action",
        "refresh_state",
        "refresh_bridge_operation",
        "remove_package",
        "reset_index",
        "set_context",
        "set_history_retention",
        "set_rpc_usage_mode",
        "verify_setup",
        "what_changed",
        // The makinaX server's reviewed allowlist (makinax_surface::ALLOW).
        "get_module_state",
        "get_module_events",
        "get_proof",
        "check_root",
        "list_owner_functions",
        "get_cctp_attestation",
    ];
    #[cfg(feature = "write")]
    expected.extend([
        // Checkout and invoice requests (write build only).
        "start_checkout",
        "record_renewal_choice",
        "submit_checkout",
        "checkout_link",
        "change_country",
        "request_invoice",
        "acknowledge_recovery_backup",
        "defer_recovery_backup",
        "set_safe_api_key",
        "configure_guardian",
        "select_setup_packages",
        "discard_setup_batch",
        "use_owner_export_for_setup",
        "use_safe_service_for_setup",
        "get_first_action",
        "finalize_root_update",
        "get_reviewed_batch_status",
        "propose_owner_change",
        "prepare_core_hype_top_up",
        "get_core_hype_top_up_status",
        "get_add_network_gas_check",
        "get_base_gas_top_up_status",
        "portal_link",
        "portal_pairings",
        "routine_check",
        "get_hyperliquid_signer_status",
        "prepare_hyperliquid_signer",
        "prepare_hyperliquid_signer_removal",
        "run_activation_steps",
        "get_hyperliquid_account_settings",
        "apply_hyperliquid_account_change",
        "present_hyperliquid_account_action",
        "set_hyperliquid_agent_stopped",
        "protect_position",
        "cancel_protection",
        "prepare_perp_order",
        "submit_hyperliquid_account_signature",
        "get_watchdog_settings",
        "restart_watchdog",
        "apply_watchdog_settings",
        "prepare_operator_guardian_funding",
        "get_operator_guardian_funding_status",
        "execute_operator_guardian_funding",
        "prepare_gas_route",
        "prepare_gas_return",
        "send_prepared_gas",
        "get_gas_send_status",
        "get_funding_plan",
        // The spending plan's owner approval from chat, by signature (the show/paste pair, like the mandate's).
        "present_funding_plan_for_signing",
        "submit_funding_plan_signature",
        // The plan and the limits with one owner signature.
        "present_setup_approval_for_signing",
        "submit_setup_approval_signature",
        // Plan move from chat, owner-signed.
        "get_plan_layout",
        "present_plan_move_for_signing",
        "submit_plan_move_signature",
        // Label and clear from chat.
        "set_safe_name",
        "clear_failed_operation",
        "run_funding_plan",
        "get_protection_plan",
        "get_credential_quote",
        "acquire_credential",
        "enable_guardian_protection",
        "get_setup_funding_balances",
        "get_setup_bridge_eligibility",
        "get_subscription_approval",
        "prepare_subscription_approval",
        "execute_subscription_approval",
        "renew_subscription",
        "get_checkout_draft",
        "get_checkout_review",
        "get_checkout_status",
        "get_checkout_export",
        "prepare_checkout",
        "finalize_checkout",
        "rereview_checkout_subscription",
        "close_checkout",
        "get_checkout_proposal",
        "propose_checkout",
        "replace_checkout_review",
        "update_checkout_draft",
        "get_pending_changes",
        "get_plans",
        "get_change_plan",
        "add_swapper_mapping",
        "create_operator_keystore",
        "check_unused_wallets",
        "open_owner_wizard",
        "execute_action",
        "get_swap_quote",
        "propose_onboarding_batch",
        "propose_reviewed_batch",
        "present_proposer_registration",
        "submit_proposer_signature",
        "run_quick_setup",
        "get_quick_setup_run",
        "fund_guardian",
        "propose_global_mandate",
        "get_mandate_interview",
        // Headless signing: the show/paste pair is signature transport, not an approval surface; the owner's signature over the exact presented bytes is the authorization, produced on the user's own device.
        "present_mandate_for_signing",
        "submit_mandate_signature",
        "present_batch_for_signing",
        "submit_batch_signature",
        "record_review_outcome",
        "open_tools",
        "resolve_operation",
        "cancel_unresolved_send",
        "set_execution_paused",
        // The owner's stop-loss market allowance (read and set).
        "get_stop_loss_slippage",
        "set_stop_loss_slippage",
        "owner_signed_step",
        "simulate_action",
        "simulate_reviewed_setup",
    ]);
    expected.sort();
    let expected: Vec<String> = expected.into_iter().map(String::from).collect();
    assert_eq!(names, expected);

    // Reviews are a comfort rail: record_review_outcome is on the MCP surface but demands a verbatim attestation and is immutably logged.
    // Mandate activation is a security rail: no tool may look like an activation surface; that requires a Safe owner signature on the owner endpoint.
    for name in &names {
        for verb in [
            "approve",
            "activate",
            "confirm_action",
            "resolve_pending",
            "accept",
        ] {
            assert!(
                !name.contains(verb),
                "invariant 2 violated: tool `{}` looks like a self-approval surface",
                name
            );
        }
    }
}

#[cfg(feature = "write")]
#[test]
fn quick_setup_tool_metadata_matches_the_canonical_owner_sequence() {
    let tools = Service::combined_router().list_all();
    let tool = tools.iter().find(|t| t.name == "run_quick_setup").unwrap();
    let description = tool.description.as_deref().unwrap();
    assert!(
        description
            .contains("creates the Safe owned by the recorded wallets at their threshold (the agent key is never an owner)")
    );
    assert!(description.contains("the owner's setup approval creates it"));
    assert!(!description.contains("hands the Safe"));
    assert!(description.contains("mandate is conditional"));
    assert!(description.contains("get_onboarding_status"));
    assert!(!description.contains("still sole owner"));
    let skill = include_str!("../../skills/orbit-onboarding/SKILL.md");
    assert!(!skill.contains("Do NOT ask again for the credential purchase"));
    assert!(!skill.contains("it holds the process lock"));
    // The key is free; nothing to quote or approve.
    assert!(!skill.contains("ORIGINAL purchase_cap_base_units"));
    assert!(skill.contains("never accept the Terms for them"));
}

// ── Package tools ────────────────────────────────────────────────────────

pub(crate) mod package_tools {
    use super::*;
    use crate::packages::test_support::{
        VECTORS_KEY, content_only_manifest, demo_manifest, sign_manifest,
    };

    /// `curator_auth` is derived from the credential store and the installed manifests, never from "the user was told to do it".
    /// Walks the three states in onboarding order and asserts each against the world.
    #[tokio::test]
    async fn curator_auth_is_derived_from_the_world() {
        use crate::truth::Tri;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        // 1. Blank slate: nothing installed or registered; not done, and it names the curator Orbit trusts so the instruction is a command.
        let f = svc.onboarding_facts("demo").await;
        assert_eq!(f.curator_auth, Tri::Known(false));
        assert_eq!(f.curators_needing_auth, vec!["dialectic".to_string()]);

        // 2. A paid feed package installed with no credential anywhere: still not done, and the curator is named by the manifest that states the requirement.
        let raw = on_mainnet(demo_manifest(
            "dialectic/usd-yield",
            Some("http://127.0.0.1:1"),
        ));
        let manifest = crate::packages::verify_manifest(&raw).unwrap();
        assert!(
            crate::packages::requires_paid_entitlement(&manifest) == Some(true),
            "the fixture must be a PAID package, or this test proves nothing"
        );
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/usd-yield".into(),
                    version: manifest.version.clone(),
                    installed_at_unix: 1_753_000_000,
                    api_key: None,
                    manifest: manifest.clone(),
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let f = svc.onboarding_facts("demo").await;
        assert_eq!(
            f.curator_auth,
            Tri::Known(false),
            "a paid feed with no resolvable credential is not authenticated"
        );
        assert_eq!(f.curators_needing_auth, vec!["dialectic".to_string()]);

        // 3. Register the credential the way `register-api-key` does: the stage flips without the package record being touched.
        svc.inner
            .credentials
            .store(
                "dialectic",
                "sk_live_registered_1234",
                "http://127.0.0.1:1",
                1,
                None,
            )
            .unwrap();
        let f = svc.onboarding_facts("demo").await;
        assert_eq!(f.curator_auth, Tri::Known(true));
        assert!(f.curators_needing_auth.is_empty());
        assert_eq!(
            svc.inner.packages.list("demo").unwrap()[0].api_key,
            None,
            "the package record still holds no secret — the credential lives beside the \
             curator, which is why a record upsert cannot truncate it"
        );
    }

    /// `curator_auth` is scoped per safe: a credential bound to one safe does not satisfy the stage for another.
    /// Two safes, one credential bound to the first; asserts the stage, not just the store.
    #[tokio::test]
    async fn a_credential_bound_to_one_safe_does_not_satisfy_another() {
        use crate::truth::Tri;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        let raw = on_mainnet(demo_manifest(
            "dialectic/usd-yield",
            Some("http://127.0.0.1:1"),
        ));
        let manifest = crate::packages::verify_manifest(&raw).unwrap();
        assert!(
            crate::packages::requires_paid_entitlement(&manifest) == Some(true),
            "the fixture must be a PAID package, or the stage never asks about credentials"
        );
        for machine in ["demo", "second"] {
            svc.inner
                .packages
                .install(
                    machine,
                    crate::packages::registry::InstalledPackage {
                        package_id: "dialectic/usd-yield".into(),
                        version: manifest.version.clone(),
                        installed_at_unix: 1_753_000_000,
                        api_key: None,
                        manifest: manifest.clone(),
                        content_hash: None,
                        signed_manifest: None,
                    },
                )
                .unwrap();
        }

        // A credential the curator issued against `demo`'s safe.
        let demo_safe = svc.settings().machines["demo"].safe;
        let second_safe = svc.settings().machines["second"].safe;
        assert_ne!(demo_safe, second_safe, "the two safes must actually differ");
        svc.inner
            .credentials
            .store(
                "dialectic",
                "dlk_bound_to_demo",
                "http://127.0.0.1:1",
                1,
                Some(demo_safe),
            )
            .unwrap();

        let demo = svc.onboarding_facts("demo").await;
        assert_eq!(
            demo.curator_auth,
            Tri::Known(true),
            "the safe the credential was issued for IS authenticated"
        );

        let second = svc.onboarding_facts("second").await;
        assert_eq!(
            second.curator_auth,
            Tri::Known(false),
            "a safe holding NO credential of its own must not be waved through on another \
             safe's key — it would then bill against that safe's entitlement"
        );
        assert_eq!(
            second.curators_needing_auth,
            vec!["dialectic".to_string()],
            "and it must NAME the curator, so the instruction is a command rather than a \
             description of a problem"
        );
    }

    /// A credential registered the manual way has no recorded safe and keeps satisfying every safe, since `register-api-key` never asks which safe a key is for.
    #[tokio::test]
    async fn a_legacy_unscoped_credential_still_satisfies_every_safe() {
        use crate::truth::Tri;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        let raw = on_mainnet(demo_manifest(
            "dialectic/usd-yield",
            Some("http://127.0.0.1:1"),
        ));
        let manifest = crate::packages::verify_manifest(&raw).unwrap();
        for machine in ["demo", "second"] {
            svc.inner
                .packages
                .install(
                    machine,
                    crate::packages::registry::InstalledPackage {
                        package_id: "dialectic/usd-yield".into(),
                        version: manifest.version.clone(),
                        installed_at_unix: 1_753_000_000,
                        api_key: None,
                        manifest: manifest.clone(),
                        content_hash: None,
                        signed_manifest: None,
                    },
                )
                .unwrap();
        }
        // `None` — exactly what `register-api-key` writes.
        svc.inner
            .credentials
            .store(
                "dialectic",
                "sk_pasted_by_hand",
                "http://127.0.0.1:1",
                1,
                None,
            )
            .unwrap();

        for machine in ["demo", "second"] {
            assert_eq!(
                svc.onboarding_facts(machine).await.curator_auth,
                Tri::Known(true),
                "{machine}: an unscoped credential might be this safe's — nothing knows \
                 otherwise, and refusing it would break installs that predate safe binding"
            );
        }
    }

    /// A legacy free package must not put its curator into `curators_needing_auth` (the filter deliberately includes UNKNOWN).
    #[tokio::test]
    async fn a_legacy_free_feed_package_demands_no_credential() {
        use crate::truth::Tri;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        // A schema-3 package with a feed and no `subscription` block: the ordinary free package.
        let mut raw = demo_manifest("dialectic/legacy-free", Some("http://127.0.0.1:1"));
        raw.as_object_mut().unwrap().remove("subscription");
        raw["metadata"]["tier"] = serde_json::json!("free");
        let raw = on_mainnet(raw);
        let manifest = crate::packages::verify_manifest(&raw).unwrap();
        assert_eq!(
            crate::packages::requires_paid_entitlement(&manifest),
            Some(false),
            "the fixture must be a legacy FREE package, or this test proves nothing"
        );
        assert!(
            manifest.chains.values().any(|c| c.feed.is_some()),
            "and it must carry a feed, or it never reaches the filter under test"
        );
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/legacy-free".into(),
                    version: manifest.version.clone(),
                    installed_at_unix: 1_753_000_000,
                    api_key: None,
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();

        let f = svc.onboarding_facts("demo").await;
        assert!(
            f.curators_needing_auth.is_empty(),
            "a free package states no credential requirement, so nothing may name a curator \
             to authenticate with: {:?}",
            f.curators_needing_auth
        );
        assert_eq!(
            f.curator_auth,
            Tri::Known(true),
            "with only free packages installed there is nothing left to authenticate for"
        );

        // Non-vacuity: the legacy paid shape alongside it still demands one; otherwise this would pass against a filter that demands nothing.
        let paid = on_mainnet(demo_manifest(
            "dialectic/usd-yield",
            Some("http://127.0.0.1:1"),
        ));
        let paid = crate::packages::verify_manifest(&paid).unwrap();
        assert_eq!(
            crate::packages::requires_paid_entitlement(&paid),
            Some(true)
        );
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/usd-yield".into(),
                    version: paid.version.clone(),
                    installed_at_unix: 1_753_000_000,
                    api_key: None,
                    manifest: paid,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let f = svc.onboarding_facts("demo").await;
        assert_eq!(f.curators_needing_auth, vec!["dialectic".to_string()]);
        assert_eq!(f.curator_auth, Tri::Known(false));
    }

    fn text_of(res: &CallToolResult) -> serde_json::Value {
        let text = match &res.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            _ => panic!("expected text"),
        };
        serde_json::from_str(&text).unwrap()
    }

    /// Re-key a demo manifest onto mainnet (chain 1) to match the
    /// offline_service machine, then sign it.
    fn on_mainnet(mut v: serde_json::Value) -> serde_json::Value {
        let chain = v["chains"]["8453"].take();
        v["chains"] = serde_json::json!({ "1": chain });
        v["metadata"]["chains"] = serde_json::json!([1]);
        sign_manifest(&mut v, VECTORS_KEY);
        v
    }

    pub(crate) async fn packages_service(dir: &std::path::Path) -> Service {
        packages_service_with_feed(dir, "http://127.0.0.1:1").await
    }

    async fn packages_service_with_feed(dir: &std::path::Path, feed: &str) -> Service {
        // Catalog: a feed-bearing package, a content-only package, one on
        // the WRONG chain, and one tampered post-signing.
        let usd = on_mainnet(demo_manifest("dialectic/usd-yield", Some(feed)));
        let starter = on_mainnet(content_only_manifest("dialectic/starter-kit"));
        let basic = on_mainnet(content_only_manifest("dialectic/basic-ops-subscribe"));
        let mut base_only = demo_manifest("dialectic/base-only", Some(feed));
        sign_manifest(&mut base_only, VECTORS_KEY);
        let mut tampered = on_mainnet(demo_manifest("dialectic/evil", None));
        tampered["metadata"]["name"] = serde_json::json!("Tampered By Host");
        // Validly signed but claim-false at L1: two positions share a positionId, a hard hygiene defect the audit gate must refuse without accept_issues.
        let mut badclaims = demo_manifest("dialectic/badclaims", None);
        // This fixture isolates claim validation, not paid access. A signed
        // free declaration keeps accept_issues independent of billing.
        badclaims["access"] = serde_json::json!({"min_tier":"free"});
        let dup = badclaims["chains"]["8453"]["positions"][0]["positionId"].clone();
        badclaims["chains"]["8453"]["positions"][1]["positionId"] = dup;
        let badclaims = on_mainnet(badclaims);
        let catalog = serde_json::json!({
            "schema_version": "1",
            "packages": [usd, starter, basic, base_only, tampered, badclaims],
        });
        let cat_path = dir.join("catalog.json");
        std::fs::write(&cat_path, serde_json::to_string_pretty(&catalog).unwrap()).unwrap();

        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

# The health_check fork-readiness probe spawns anvil, which against an
# unreachable RPC blocks for ~2 minutes AND does not honour async
# cancellation — a `tokio::time::timeout` around the call returns only when
# the child gives up. Off here so the suite stays fast; the behaviour itself
# is recorded as a finding, not hidden by this line.
[fork]
probe = "off"

[packages]
catalog_url = "{cat}"
dir = "{pkgs}"

# The fixtures sign as curator `dialectic` with the spec-vectors (anvil #0)
# key; the SHIPPED dialectic pin (the real publishing key) would rightly
# reject them. Config outranks the compiled-in pin.
[packages.trusted_curators]
dialectic = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true

# A SECOND safe, so a stage that claims to be about one safe can be caught
# answering about the store as a whole. With a single safe configured, a
# safe-blind gate and a safe-aware one are indistinguishable.
[safes.second]
chain = "mainnet"
safe = "0x00000000000000000000000000000000000000B2"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            cat = cat_path.display(),
            pkgs = dir.join("pkgs").display(),
            rootfile = ROOTFILE_FIXTURE,
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        // The Service's own state dir; otherwise the mandate resolvers fall back to the process-global `~/.orbit`.
        settings.state_dir = Some(dir.to_path_buf());
        // The owner token file defaults to `<real state dir>/owner-token` at deserialize time (a serde default), so it is declared here like the db and audit paths.
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        super::assert_hermetic(&settings, dir);
        Service::new(settings).await.unwrap()
    }

    /// The same fixture, but the safe has NO rootfile — the state every
    /// newly provisioned Safe is in.
    async fn unrooted_packages_service(dir: &std::path::Path) -> Service {
        let svc = packages_service(dir).await;
        let mut settings = svc.settings();
        settings
            .machines
            .get_mut("demo")
            .expect("demo safe")
            .rootfile = None;
        Service::new(settings).await.unwrap()
    }

    /// Minimal JSON-RPC endpoint serving one `allowedInstrRoot()` answer.
    /// Answers the same root to every caller, as the live module does (the Safe, the zero address and unrelated addresses all return the same value).
    pub(crate) async fn live_root_rpc(
        live_root: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let body_at = loop {
                    let n = stream.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..body_at]);
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buf.len() < body_at + content_len {
                    let n = stream.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let req: serde_json::Value =
                    serde_json::from_slice(&buf[body_at..body_at + content_len]).unwrap();
                let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
                let params = req["params"].as_array();
                let tx = params.and_then(|p| p.first()).and_then(|v| v.as_object());
                let input = tx
                    .and_then(|t| t.get("input").or_else(|| t.get("data")))
                    .and_then(|v| v.as_str());
                // Deliberately caller-INDEPENDENT: see live_root_rpc.
                let is_root_read = req["method"] == "eth_call" && input == Some("0x27f99dfe");
                // The configured module is a factory module (a batch whose module is foreign or missing and not this Safe's to create is refused).
                let is_module_check = req["method"] == "eth_call"
                    && input.is_some_and(|i| i.starts_with("0x22507674"));
                let result = if is_root_read {
                    live_root
                } else if is_module_check {
                    "0x0000000000000000000000000000000000000000000000000000000000000001"
                } else {
                    "0x0000000000000000000000000000000000000000000000000000000000000000"
                };
                let body = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, task)
    }

    /// A fresh Orbit install has no local root preimage but the configured Safe can carry a non-zero live root: installing a package is allowed, composing through that gap must refuse before transpilation, never reporting a vacuous "preserved 0 of 0".
    #[tokio::test]
    async fn fresh_install_refuses_compose_when_live_root_is_nonzero() {
        const LIVE_ROOT: &str =
            "0x3d8a82f7add3827c5f05f038804020d1bedcc6e322ad0ee34a2bc34259eaf3e7";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = live_root_rpc(LIVE_ROOT).await;
        let seeded = packages_service(dir.path()).await;
        let mut settings = seeded.settings();
        settings
            .machines
            .get_mut("demo")
            .expect("demo safe")
            .rootfile = None;
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        let svc = Service::new(settings).await.unwrap();

        // Prove the precondition rather than implying it through rootfile=None: a fresh, unrooted service whose local preservation baseline is exactly zero.
        assert!(
            svc.unrooted_reason("demo").is_some(),
            "fixture must be a fresh install with no loaded rootfile"
        );
        let libs = svc.library_map("demo").expect("placeholder library");
        assert_eq!(
            libs.get("demo").expect("demo placeholder").root(),
            alloy::primitives::B256::ZERO,
            "fresh local root baseline must be zero"
        );

        // Fresh install, then install package.
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            // The synthetic catalog fixture has L2 claim issues; accepting them keeps this walk focused on root continuity.
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("package installation remains valid before a root is recovered");

        // The mandate-before-compose gate answers first, so the fixture is given the mandate it would have by now; this test is about root continuity.
        {
            let now = chrono::Utc::now().timestamp();
            let g = svc.inner.indexer.lock().unwrap();
            g.insert_proposal(&crate::indexer::MandateProposal {
                id: "test-proposal".into(),
                machine: "demo".into(),
                mandate_toml: String::new(),
                diff_json: "{}".into(),
                created_unix: now,
                expires_unix: now + 86_400,
                status: "pending".into(),
            })
            .unwrap();
        }

        // The refusal must name both roots and the unrecoverable missing preimage, not proceed with an empty baseline.
        let err = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/usd-yield".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect_err("compose_root must refuse a stale/empty local baseline");
        let msg = err.to_string();
        assert!(
            msg.contains("local root"),
            "actionable mismatch missing: {msg}"
        );
        assert!(msg.contains(LIVE_ROOT), "live root missing: {msg}");
        assert!(
            msg.contains("active rootfile") || msg.contains("preimage"),
            "recovery instruction missing: {msg}"
        );
        rpc_task.abort();
    }

    /// A package that is not installed is refused with the install remedy, never with `mandate_required`.
    #[tokio::test]
    async fn compose_of_an_uninstalled_package_names_install_first() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let err = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/usd-yield".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect_err("nothing is installed");
        assert_ne!(
            err.data,
            Some(serde_json::json!({"code": "mandate_required"})),
            "{err:?}"
        );
        assert!(err.message.contains("install_package first"), "{err:?}");
    }

    /// Composing a root with no mandate in existence is refused, and the refusal names the stage: a root authorizes actions and a mandate constrains them.
    /// Write builds only, matching the gate: a read-only build cannot execute, and the publish gate composes there without a mandate.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn compose_root_is_refused_before_a_mandate_exists() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        // A package is installed, so the only thing missing is the mandate.
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("install must succeed — it is the stage BEFORE the mandate");

        let err = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/usd-yield".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect_err("compose must be refused while no mandate exists");
        // The refusal an owner page acts on is typed.
        assert_eq!(
            err.data,
            Some(serde_json::json!({"code": "mandate_required",
                "use_instead": {"tool": "propose_global_mandate"}})),
            "{err:?}"
        );

        let msg = err.to_string();
        assert!(
            msg.contains("mandate_drafted"),
            "the refusal must NAME the unsatisfied stage — that is what makes it \
             actionable rather than a wall: {msg}"
        );
        assert!(
            msg.contains("policy precedes authorization"),
            "and say WHY the order exists: {msg}"
        );
        assert!(
            msg.contains("get_onboarding_status"),
            "and point at the object that answers what remains: {msg}"
        );
    }

    /// compose_root refuses an installed package whose `async_actions` collect verb is not declared `decrease`, even one installed with `accept_issues`, through the same validator the audit runs.
    #[tokio::test]
    async fn compose_root_refuses_an_inconsistent_async_declaration() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let mut v = demo_manifest("dialectic/made-up", None);
        v["async_actions"] = serde_json::json!({ "made-up-key": [{ "request": ["ask_out"], "collect": "take_out" }] });
        v["directions"] = serde_json::json!({ "take_out": "neutral" });
        sign_manifest(&mut v, VECTORS_KEY);
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/made-up".into(),
                    version: "1.0.0".into(),
                    installed_at_unix: 0,
                    api_key: None,
                    manifest: serde_json::from_value(v).unwrap(),
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let err = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: None,
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect_err("an inconsistent async declaration must not compose");
        let msg = err.to_string();
        assert!(
            msg.contains("dialectic/made-up")
                && msg.contains("take_out")
                && msg.contains("decrease"),
            "{msg}"
        );
    }

    /// The draft read's `mandate_required` through the real tool: true for a draft naming a paid package on a Safe with no mandate, false for a free package.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_draft_read_flags_a_paid_package_without_a_mandate() {
        let dir = tempfile::tempdir().unwrap();
        // Checkout drafts refuse a symlinked state path (macOS /var).
        let svc = packages_service(&dir.path().canonicalize().unwrap()).await;
        // As in the real flow, the paid package is installed; only the mandate is missing.
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("install");
        let cfg = svc.settings().machines["demo"].clone();
        let scope = serde_json::json!({"safe":"demo","expected_safe":cfg.safe,"expected_chain_id":1,"module":cfg.module});
        let read = |svc: &Service| {
            let scope = scope.clone();
            let svc = svc.clone();
            async move {
                let r = svc
                    .get_checkout_draft(Parameters(serde_json::from_value(scope).unwrap()))
                    .await
                    .unwrap();
                text_of(&r)
            }
        };
        for (package, expected) in [
            ("dialectic/starter-kit", false),
            ("dialectic/usd-yield", true),
        ] {
            let revision = read(&svc).await["revision"].as_u64().unwrap();
            let items = read(&svc).await["items"].clone();
            if let Some(item) = items.as_array().and_then(|a| a.first()) {
                svc.update_checkout_draft(Parameters(
                    serde_json::from_value(serde_json::json!({"scope":scope,"expected_revision":revision,"change":{"kind":"remove","item_id":item["id"]}})).unwrap(),
                ))
                .await
                .unwrap();
            }
            let revision = read(&svc).await["revision"].as_u64().unwrap();
            svc.update_checkout_draft(Parameters(
                serde_json::from_value(serde_json::json!({"scope":scope,"expected_revision":revision,"change":{"kind":"add","intent":{"kind":"permission_root","gas_top_up_revision":null,"erc20_allowlist_revision":null,"package_ids":[package]}}})).unwrap(),
            ))
            .await
            .unwrap_or_else(|e| panic!("{package}: {e:?}"));
            let v = read(&svc).await;
            assert_eq!(v["mandate_required"], expected, "{package}: {v}");
        }
    }

    /// Corridor-only compose does not wait for MandateDrafted.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn compose_root_corridor_does_not_require_a_mandate() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        for package_id in ["dialectic/starter-kit", "dialectic/basic-ops-subscribe"] {
            svc.install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: package_id.into(),
                api_key: Some("k-1".into()),
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap_or_else(|e| panic!("{package_id} must install: {e}"));
        }
        let res = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![
                    ComposeAddPackage {
                        package_id: "dialectic/starter-kit".into(),
                        position_ids: None,
                    },
                    ComposeAddPackage {
                        package_id: "dialectic/basic-ops-subscribe".into(),
                        position_ids: None,
                    },
                ]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await;
        if let Err(e) = res {
            let msg = e.to_string();
            assert!(
                !msg.contains("mandate_drafted"),
                "corridor compose must not wait for a mandate: {msg}"
            );
        }
    }

    /// Composition must still permit a brand-new Safe: a module that never had setAllowedInstrRoot called reports the zero root, and a fresh Orbit's placeholder library is also zero, so there is nothing to preserve.
    /// Presses compose_root; a later failure for missing transpiler assets is fine here.
    #[tokio::test]
    async fn a_brand_new_safe_is_permitted_to_compose() {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = live_root_rpc(ZERO_ROOT).await;
        let seeded = packages_service(dir.path()).await;
        let mut settings = seeded.settings();
        settings
            .machines
            .get_mut("demo")
            .expect("demo safe")
            .rootfile = None;
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        let svc = Service::new(settings).await.unwrap();

        // The precondition, proven: unrooted, local baseline zero, and the chain agrees there is no root yet.
        assert!(
            svc.unrooted_reason("demo").is_some(),
            "fixture must be a fresh install"
        );
        assert_eq!(
            svc.library_map("demo").unwrap().get("demo").unwrap().root(),
            alloy::primitives::B256::ZERO,
        );

        let res = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: None,
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await;
        if let Err(e) = &res {
            let m = e.to_string();
            assert!(
                !m.contains("does not match live allowedInstrRoot"),
                "a brand-new Safe (live root zero, local root zero) was BLOCKED by the \
                 continuity guard — that re-closes the only route out of unrooted: {m}"
            );
        }
        rpc_task.abort();
    }

    /// Walks the route out of unrooted by pressing each button rather than listing them: install_package and compose_root must not fail with `no library loaded`.
    #[tokio::test]
    async fn the_route_out_of_unrooted_can_actually_be_walked() {
        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;

        // Step 1: the safe really is unrooted.
        assert!(
            svc.unrooted_reason("demo").is_some(),
            "fixture must start unrooted or this proves nothing"
        );

        // Step 2: install_package — the first step the guide prints.
        let res = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/usd-yield".into(),
                api_key: Some("k-1".into()),
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap_or_else(|e| {
                panic!(
                    "install_package is offered to an unrooted safe and must WORK there — \
                     it is step 2 of the only route out: {e}"
                )
            });
        let v = text_of(&res);
        assert_eq!(v["installed"]["package_id"], "dialectic/usd-yield");
        // With no root, nothing can be governed yet; the cross-check must say so rather than error.
        assert!(
            v["cross_check"]["governed"].as_array().unwrap().is_empty(),
            "an unrooted safe governs nothing: {v}"
        );

        // Step 3: compose_root. Requiring a library here would be circular: this tool produces one.
        let composed = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/usd-yield".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await;
        // compose needs staged integrations assets, which CI does not have. A `no library loaded` refusal would be the circularity; any other outcome means the path is walkable.
        if let Err(e) = &composed {
            let msg = e.to_string();
            assert!(
                !msg.contains("no library loaded"),
                "compose_root refused an unrooted safe for lack of the very thing it \
                 produces — that is the bootstrap cycle, one layer deeper: {msg}"
            );
        }
    }

    /// `health_check` against unreachable RPCs returns within a bound instead of hanging: the chain reads beside the fork probe are time-bounded too.
    #[tokio::test]
    async fn health_check_always_answers_even_when_no_chain_does() {
        let dir = tempfile::tempdir().unwrap();
        let base = packages_service(dir.path()).await;
        let mut settings = base.settings();
        // Blackholed, not refused: a connection that hangs rather than fails
        // is the case with no natural end.
        for chain in ["base", "mainnet", "hyperevm"] {
            settings
                .rpc_urls
                .insert(chain.into(), "http://10.255.255.1:81".into());
        }
        let svc = Service::new(settings).await.unwrap();

        let started = std::time::Instant::now();
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(90),
            svc.health_check(Parameters(crate::tools::HealthCheckArgs::default())),
        )
        .await;
        let took = started.elapsed();
        assert!(
            answer.is_ok(),
            "health_check must ANSWER rather than hang: still running after {took:?}"
        );
        assert!(
            answer.unwrap().is_ok(),
            "and answering is not the same as erroring out"
        );
    }

    /// Walks the real first tool with a probe-enabled, accepting-but-silent fork source. The current-thread runtime and ticker make runtime starvation observable.
    /// A silent source gives no verdict: `health_check` says `not_checked`, never `fail`. Write build only: `fork_readiness` is populated behind `feature = "write"`.
    #[cfg(feature = "write")]
    #[tokio::test(flavor = "current_thread")]
    async fn health_check_returns_when_the_fork_probe_has_no_verdict_without_blocking_runtime() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let dir = tempfile::tempdir().unwrap();
        let base = packages_service(dir.path()).await;
        let mut settings = base.settings();

        // Keep ordinary health reads responsive; isolate the fault to the
        // fork source the readiness probe consumes.
        let (live_url, live_task) =
            live_root_rpc("0x0000000000000000000000000000000000000000000000000000000000000001")
                .await;
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(live_url));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent_url = format!("http://{}", listener.local_addr().unwrap());
        let silent_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let _stream = stream;
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                });
            }
        });
        settings
            .fork
            .source_rpc_urls
            .insert("mainnet".into(), silent_url.clone());
        settings.fork.probe = "auto".into();
        settings.fork.timeout_ms = 120_000; // normal simulation budget
        settings.fork.retries = 5;
        // Without a simulator on this computer (CI's read-write lane has
        // none) the fork fails at once, which IS a verdict.
        let simulator_found =
            crate::writes::fork::backend_path("mainnet", &settings.makinax_config().fork).is_ok();
        let svc = Service::new(settings).await.unwrap();

        let ticked = Arc::new(AtomicBool::new(false));
        let ticked_task = ticked.clone();
        let ticker = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            ticked_task.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            svc.health_check(Parameters(crate::tools::HealthCheckArgs::default())),
        )
        .await
        .expect("health_check must return within its own deadline")
        .expect("health_check returns a diagnostic payload");
        let elapsed = started.elapsed();
        ticker.await.unwrap();

        assert!(ticked.load(Ordering::SeqCst), "fork startup blocked Tokio");
        assert!(elapsed < std::time::Duration::from_secs(25), "{elapsed:?}");
        let body = text_of(&result);
        let readiness = &body["machines"][0]["fork_readiness"];
        if !simulator_found {
            assert_eq!(readiness["status"], "fail", "{readiness}");
            assert_eq!(readiness["cause"], "simulator_missing", "{readiness}");
            silent_task.abort();
            live_task.abort();
            return;
        }
        assert_eq!(readiness["status"], "not_checked", "{readiness}");
        assert!(readiness.get("error").is_none(), "{readiness}");
        let note = readiness["note"].as_str().unwrap();
        assert!(note.contains("isn't a failure"), "{note}");
        for contradiction in [
            "IGNORE ANY ADVICE",
            "THIS IS NOT A PREDICTION",
            "timeout_ms",
        ] {
            assert!(!note.contains(contradiction), "{note}");
        }
        assert!(!note.contains(&silent_url), "{note}");
        silent_task.abort();
        live_task.abort();
    }

    /// `health_check` hands the agent a service's heartbeat `last_error`; no provider endpoint may survive in it (`beat_with` masks credential-shaped path segments but keeps the host for logs).
    #[tokio::test]
    async fn health_check_names_no_endpoint_in_a_heartbeat_failure() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let hb_dir = crate::reliability::heartbeat_dir_in(&svc.state_dir());
        crate::reliability::beat_with(
            &hb_dir,
            "mcp",
            chrono::Utc::now().timestamp(),
            Some((
                3,
                "rpc error sending request for url (https://example.invalid/v2/SECRETKEY123/): timed out",
            )),
        );
        let res = svc
            .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
            .await
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
        let beats = v["reliability"]["heartbeats"].as_array().unwrap();
        let mcp = beats
            .iter()
            .find(|b| b["service"] == "mcp")
            .unwrap_or_else(|| panic!("no mcp heartbeat: {v}"));
        let last_error = mcp["last_error"].as_str().unwrap_or_default();
        // The field this test targets, not the whole answer: `health_check`
        // legitimately names other URLs elsewhere (e.g. the integrations
        // repo it stages) that are not a leak and are out of scope here.
        assert!(
            !last_error.is_empty(),
            "the failure disappeared instead of being redacted: {mcp}"
        );
        assert!(
            !last_error.contains("SECRETKEY123"),
            "key leaked: {last_error}"
        );
        assert!(
            !last_error.contains("example.invalid"),
            "host leaked: {last_error}"
        );
        assert!(
            !last_error.contains("://"),
            "a URL reached the agent: {last_error}"
        );
    }

    /// Walks all the bootstrap tools: none offered to an unrooted safe may fail with `no library loaded`, the circularity the bootstrap path exists to avoid. Other failures are fine here.
    #[tokio::test]
    async fn no_bootstrap_tool_demands_the_library_it_exists_to_create() {
        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;
        let mut broken: Vec<String> = Vec::new();
        let mut walked: Vec<&str> = Vec::new();

        // Each call is time-bounded: several read the chain through a dead RPC port. A timeout is safe to treat as not the bug, since `no library loaded` is returned instantly.
        // Every real answer walked here is also read for what an agent would relay to the user.
        let mut relayed: Vec<(&str, serde_json::Value)> = Vec::new();
        macro_rules! walk {
            ($name:literal, $call:expr) => {{
                walked.push($name);
                let bounded = tokio::time::timeout(std::time::Duration::from_secs(3), $call).await;
                if let Ok(Err(e)) = &bounded {
                    let m = e.to_string();
                    if m.contains("no library loaded") {
                        broken.push(format!("{}: {m}", $name));
                    }
                }
                if let Ok(Ok(r)) = &bounded
                    && let Some(text) = r.content.first().and_then(|c| c.as_text())
                    && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text.text)
                {
                    relayed.push(($name, v));
                }
            }};
        }

        walk!(
            "health_check",
            svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        );
        walk!("list_safes", svc.list_safes(Parameters(EmptyArgs {})));
        walk!("get_context", svc.get_context(Parameters(EmptyArgs {})));
        walk!("refresh_state", svc.refresh_state(Parameters(EmptyArgs {})));
        walk!(
            "set_context",
            svc.set_context(Parameters(SetContextArgs {
                machine: "demo".into()
            }))
        );
        walk!(
            "verify_setup",
            svc.verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into())
            }))
        );
        walk!(
            "list_packages",
            svc.list_packages(Parameters(ListPackagesArgs {
                strategy_type: None,
                asset: None,
                chain: None,
                tier: None,
            }))
        );
        walk!(
            "get_package",
            svc.get_package(Parameters(GetPackageArgs {
                package_id: "dialectic/usd-yield".into(),
            }))
        );
        walk!(
            "audit_package",
            svc.audit_package(Parameters(AuditPackageArgs {
                package_id: "dialectic/usd-yield".into(),
                machine: Some("demo".into()),
                api_key: None,
                depth: None,
                staged_sources: None,
            }))
        );
        walk!(
            "install_package",
            svc.install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/usd-yield".into(),
                api_key: Some("k-1".into()),
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
        );
        walk!(
            "package_health",
            svc.package_health(Parameters(PackageHealthArgs {
                machine: Some("demo".into())
            }))
        );
        walk!(
            "remove_package",
            svc.remove_package(Parameters(RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/usd-yield".into(),
            }))
        );
        walk!(
            "export_module_state",
            svc.export_module_state(Parameters(ExportModuleStateArgs {
                machine: Some("demo".into()),
            }))
        );
        walk!(
            "generate_onboarding_batch",
            svc.generate_onboarding_batch(Parameters(GenerateOnboardingBatchArgs {
                machine: Some("demo".into()),
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
            }))
        );
        walk!(
            "compose_root",
            svc.compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: None,
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
        );
        #[cfg(feature = "write")]
        {
            use crate::tools::write_tools::ProposeGlobalMandateArgs;
            let cfg = svc.machine_cfg("demo").unwrap();
            let identity = crate::watchdog_settings::Identity {
                safe: "demo".into(),
                expected_safe: cfg.safe,
                expected_chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap(),
            };
            walk!(
                "get_credential_quote",
                svc.get_credential_quote(Parameters(identity.clone()))
            );
            walk!(
                "acquire_credential",
                svc.acquire_credential(Parameters(crate::tools::credential_tools::AcquireArgs {
                    identity: identity.clone(),
                    revision: Some(alloy::primitives::B256::ZERO)
                }))
            );
            walk!(
                "get_watchdog_settings",
                svc.get_watchdog_settings(Parameters(identity.clone()))
            );
            walk!(
                "get_protection_plan",
                svc.get_protection_plan(Parameters(identity.clone()))
            );
            walk!(
                "prepare_operator_guardian_funding",
                svc.prepare_operator_guardian_funding(Parameters(identity.clone()))
            );
            walk!(
                "get_operator_guardian_funding_status",
                svc.get_operator_guardian_funding_status(Parameters(
                    crate::tools::gas_tools::OperatorGuardianFundingArgs {
                        identity: identity.clone(),
                        plan_id: alloy::primitives::B256::ZERO,
                    }
                ))
            );
            walk!(
                "execute_operator_guardian_funding",
                svc.execute_operator_guardian_funding(Parameters(
                    crate::tools::gas_tools::OperatorGuardianFundingArgs {
                        identity: identity.clone(),
                        plan_id: alloy::primitives::B256::ZERO,
                    }
                ))
            );
            walk!(
                "enable_guardian_protection",
                svc.enable_guardian_protection(Parameters(
                    crate::tools::protection_tools::EnableArgs {
                        identity: identity.clone(),
                        revision: alloy::primitives::B256::ZERO,
                    }
                ))
            );
            walk!(
                "get_setup_bridge_eligibility",
                svc.get_setup_bridge_eligibility(Parameters(
                    crate::tools::bridge_eligibility::Args {
                        source: identity.clone(),
                        destination: identity.clone(),
                    }
                ))
            );
            walk!(
                "get_reviewed_batch_status",
                svc.get_reviewed_batch_status(Parameters(
                    crate::tools::finalize_setup::ReviewedBatchStatusArgs {
                        safe: identity.safe.clone(),
                        expected_safe: identity.expected_safe,
                        expected_chain_id: identity.expected_chain_id,
                        safe_tx_hash: alloy::primitives::B256::ZERO,
                    }
                ))
            );
            walk!(
                "simulate_reviewed_setup",
                svc.simulate_reviewed_setup(Parameters(
                    crate::tools::finalize_setup::ReviewedBatchStatusArgs {
                        safe: identity.safe.clone(),
                        expected_safe: identity.expected_safe,
                        expected_chain_id: identity.expected_chain_id,
                        safe_tx_hash: alloy::primitives::B256::ZERO,
                    }
                ))
            );
            walk!(
                "apply_watchdog_settings",
                svc.apply_watchdog_settings(Parameters(crate::watchdog_settings::Edit {
                    identity: identity.clone(),
                    revision: "missing-review".into(),
                    settings: crate::watchdog_settings::LocalSettings {
                        poll_interval_s: 30,
                        bleed_threshold: 0.01,
                        window_cooldown_multiple: 2,
                        max_bleeding_actions: 2,
                        max_window_loss: None,
                    },
                    confirm: None,
                    signature: None,
                    signer_address: None,
                }))
            );
            walk!(
                "restart_watchdog",
                svc.restart_watchdog(Parameters(crate::watchdog_restart::RestartArgs {
                    identity,
                    expected_revision: "missing-review".into(),
                    expected_rpc_revision: "missing-review".into(),
                    expected_instance_id: "missing-instance".into(),
                }))
            );
            // The global path is the one bootstrap route; it needs no library.
            walk!(
                "propose_global_mandate",
                svc.propose_global_mandate(Parameters(ProposeGlobalMandateArgs {
                    based_on_proposal: None,
                    carry_over: None,
                    expected_base: None,
                    answers: Default::default(),
                    profile: None,
                    accept_scope_contradiction: None,
                    overrides: Default::default(),
                }))
            );
        }

        // `self_update` is deliberately not walked: it downloads and swaps the running binary, which would mutate the machine running the suite.
        // Every tool is offered regardless of root state, so the completeness check is scoped to the bootstrap path out of unrooted; execution tools are covered by `an_unrooted_safe_is_refused_per_safe`.
        let bootstrap: std::collections::BTreeSet<&str> =
            Service::UNROOTED_TOOLS.iter().copied().collect();
        let unwalked: Vec<&&str> = bootstrap
            .iter()
            .filter(|n| **n != "self_update" && !walked.contains(*n))
            .collect();
        assert!(
            unwalked.is_empty(),
            "these bootstrap tools are the documented way out of unrooted but no one presses \
             them here — add them to the walk: {unwalked:?}"
        );

        assert!(
            broken.is_empty(),
            "these bootstrap tools demand a library the bootstrap path is what CREATES:\n  {}",
            broken.join("\n  ")
        );

        // What any of these answers hands an agent to relay is in owner words.
        let tools = Service::tool_names();
        let jargon: Vec<String> = relayed
            .iter()
            .flat_map(|(name, v)| {
                crate::onboard::owner_words::user_fields(v)
                    .into_iter()
                    .filter_map(|(at, text)| {
                        let found = crate::onboard::owner_words::jargon(&text, &tools);
                        (!found.is_empty()).then(|| format!("{name}{at}: {found:?} in {text}"))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(!relayed.is_empty());
        assert!(jargon.is_empty(), "{jargon:#?}");
    }

    /// Tool descriptions are relayed too; none names the token standard ("Token Transfers", or just "token"). Identifiers are fine.
    #[test]
    fn no_tool_description_names_the_token_standard() {
        let bad: Vec<String> = Service::tool_names()
            .into_iter()
            .filter_map(|name| {
                let tool = Service::tool_descriptor(&name)?;
                // The description and every argument's description.
                let d = format!(
                    "{} {}",
                    tool.description.as_deref().unwrap_or(""),
                    serde_json::Value::Object((*tool.input_schema).clone())
                );
                let found: Vec<String> = crate::onboard::owner_words::jargon(&d, &[])
                    .into_iter()
                    .filter(|w| w.starts_with("ERC"))
                    .collect();
                (!found.is_empty()).then(|| format!("{name}: {found:?}"))
            })
            .collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// An execution tool must refuse for this safe, naming it: rooting one safe must not expose the write surface for another, unrooted, safe.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_unrooted_safe_is_refused_per_safe_with_the_way_out() {
        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;

        let err = svc
            .resolve_machine_rooted(Some("demo".into()), "executing an action against a safe")
            .expect_err("an unrooted safe must be refused");
        let msg = err.to_string();

        assert!(
            msg.contains("demo"),
            "the refusal must name WHICH safe — that is the whole point of moving the gate \
             per-safe: {msg}"
        );
        assert!(
            msg.contains("another safe on this server may well be rooted")
                || msg.contains("property of THIS safe"),
            "it must say the verdict is about this safe alone: {msg}"
        );
        for step in ["compose_root", "setAllowedInstrRoot", "refresh_state"] {
            assert!(
                msg.contains(step),
                "invariant 3: a refusal carries an actionable remedy — `{step}` missing \
                 from: {msg}"
            );
        }

        // And the tool is still offered: reachable-and-refusing is the contract.
        assert!(
            svc.offered_tool_names()
                .iter()
                .any(|n| n == "execute_action"),
            "execution tools stay visible; they refuse per call"
        );
    }

    /// Swaps open the gate only through an Orbit-minted, machine-bound quote, never through the caller's label (four directions).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_root_gate_exempts_swaps_only_through_the_kits_own_quote() {
        use crate::writes::{CallSpec, SwapOrderArgs};
        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;
        let gate = |call: &CallSpec| {
            svc.resolve_machine_rooted_or_quoted_swap(
                Some("demo".into()),
                call,
                "executing an action against a safe",
            )
        };

        // (1) A non-swap on an unrooted safe still refuses; fails if the exemption ever widens past swaps.
        let not_a_swap = CallSpec::Raw {
            to: "0x1111111111111111111111111111111111111111".into(),
            data: "0x".into(),
            value: None,
        };
        let msg = gate(&not_a_swap)
            .expect_err("a non-swap on an unrooted safe must keep refusing")
            .to_string();
        assert!(
            msg.contains("needs an instruction root"),
            "the non-swap refusal is the ROOT refusal, unchanged: {msg}"
        );
        assert!(
            msg.contains("Swaps are the exception"),
            "the refusal names the one legal way out: {msg}"
        );

        // (2) `kind: "swap"` alone is a caller-supplied label and buys nothing: no quote_id, refused.
        let labelled_only = CallSpec::Swap {
            quote_id: None,
            order: Some(SwapOrderArgs {
                swapper_id: 1,
                input_token: "0x1111111111111111111111111111111111111111".into(),
                output_token: "0x2222222222222222222222222222222222222222".into(),
                input_amount: "1".into(),
                min_output_amount: "1".into(),
                data: "0x".into(),
            }),
        };
        gate(&labelled_only)
            .expect_err("a swap with no Orbit-minted quote is just a label, and it refuses");

        // (3) A quote_id Orbit never minted refuses identically.
        let unknown_quote = CallSpec::Swap {
            quote_id: Some("q-nobody-minted".into()),
            order: None,
        };
        gate(&unknown_quote).expect_err("an unknown quote_id must not open the gate");

        // (4) A quote minted for another machine refuses: machine-bound means bound.
        let foreign = svc.pipeline().quotes.put("some-other-safe", test_quote());
        gate(&CallSpec::Swap {
            quote_id: Some(foreign.clone()),
            order: None,
        })
        .expect_err("a quote minted for another safe must not open this safe's gate");

        // (5) The exemption itself: a quote Orbit minted for this machine opens the gate on an unrooted safe.
        let mine = svc.pipeline().quotes.put("demo", test_quote());
        let (machine, _) = gate(&CallSpec::Swap {
            quote_id: Some(mine),
            order: None,
        })
        .expect("an Orbit-minted, machine-bound quote is the one legal key");
        assert_eq!(machine, "demo");
    }

    /// A stale-but-known quote admitted at the unrooted entry composes with depth's re-quote: staleness is not refused, and the re-quote runs exactly once with the stale quote's own parameters, never the stale calldata.
    /// The `auto_requoted` note and fresh calldata execution need a live chain and are pinned by `tests/e2e_swap.rs`.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_entry_admitted_stale_quote_is_requoted_at_depth_not_refused() {
        use crate::writes::CallSpec;
        use std::sync::Mutex as StdMutex;

        /// Records every request it serves, so "exactly once, identical parameters" is measured.
        struct RecordingAdapter {
            calls: StdMutex<Vec<(String, String, String)>>,
        }
        #[async_trait::async_trait]
        impl crate::quotes::QuoteAdapter for RecordingAdapter {
            fn name(&self) -> &'static str {
                "recording"
            }
            async fn quote(
                &self,
                req: &crate::quotes::QuoteRequest<'_>,
            ) -> makinax::ext::Result<crate::quotes::Quote> {
                self.calls.lock().unwrap().push((
                    format!("{:?}", req.input_token),
                    format!("{:?}", req.output_token),
                    req.input_amount.to_string(),
                ));
                Ok(crate::quotes::Quote {
                    adapter: "recording",
                    ..test_quote()
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;
        let mut ctx = svc.pipeline();
        // TTL 0: every quote is stale the moment it exists.
        ctx.quotes = std::sync::Arc::new(crate::quotes::QuoteStore::new(0));
        let adapter = std::sync::Arc::new(RecordingAdapter {
            calls: StdMutex::new(Vec::new()),
        });
        ctx.adapters = vec![adapter.clone()];

        let stale_id = ctx.quotes.put("demo", test_quote());

        // Entry half: the gate admits the stale-but-known quote on the unrooted safe, against the same TTL-0 store depth reads.
        let admitted = {
            // The gate consults the Service's pipeline snapshot; drive it
            // directly against the ctx under test via the same store.
            ctx.quotes.get_even_if_stale(&stale_id, "demo").is_ok()
        };
        assert!(admitted, "entry accepts stale-but-known by design");

        // Depth half.
        let cfg = ctx.cfg("demo").expect("demo cfg").clone();
        let err = crate::pipeline::resolve_call(
            &ctx,
            "demo",
            &cfg,
            &CallSpec::Swap {
                quote_id: Some(stale_id.clone()),
                order: None,
            },
        )
        .await
        .expect_err("the fixture stops at the unconfigured swapper mapping, by design");

        // Staleness was not the refusal: depth moved past it to a later stage.
        let msg = err.to_string();
        assert!(
            !msg.contains("stale") && !msg.contains("not found"),
            "depth must not refuse a known-stale quote: {msg}"
        );

        // The re-quote ran exactly once, with the stale quote's own parameters, never the stale calldata.
        let calls = adapter.calls.lock().unwrap();
        let q = test_quote();
        assert_eq!(calls.len(), 1, "one re-quote, exactly: {calls:?}");
        assert_eq!(
            calls[0],
            (
                format!("{:?}", q.input_token),
                format!("{:?}", q.output_token),
                q.input_amount.to_string()
            ),
            "identical parameters — the re-quote asks the same question, fresher"
        );
    }

    #[cfg(feature = "write")]
    fn test_quote() -> crate::quotes::Quote {
        use alloy::primitives::{Address, Bytes, U256};
        crate::quotes::Quote {
            adapter: "kyber",
            input_token: Address::ZERO,
            output_token: Address::ZERO,
            input_amount: U256::from(1u64),
            expected_out: U256::from(1u64),
            min_out: U256::from(1u64),
            data: Bytes::new(),
            execution_target: Address::ZERO,
            approval_target: Address::ZERO,
            price_impact_pct: None,
            valid_hint_s: 30,
            slippage_bps: 50,
        }
    }

    /// The no-args interview carries the preset block byte-equal to its one producer, the block /api/config serves, with raw column values (the debt precedence chain is not pre-resolved).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_no_args_interview_serves_the_preset_block_byte_equal() {
        use crate::tools::write_tools::ProposeGlobalMandateArgs;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let res = svc
            .propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
                ProposeGlobalMandateArgs {
                    based_on_proposal: None,
                    carry_over: None,
                    expected_base: None,
                    answers: Default::default(),
                    profile: None,
                    accept_scope_contradiction: None,
                    overrides: Default::default(),
                },
            ))
            .await
            .expect("no answers, no profile: the interview");
        let body = text_of(&res);
        assert_eq!(body["stage"], "adoption", "{body}");
        assert_eq!(
            body["presets"],
            crate::presets::served(),
            "the interview's preset block is the producer's, byte-equal"
        );
    }

    /// Preset-then-edit: overrides land in the proposed document, and an unknown field id refuses rather than silently dropping the edit.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_preset_override_lands_and_an_unknown_field_refuses() {
        use crate::tools::write_tools::ProposeGlobalMandateArgs;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };

        // CAUTIOUS derives per_tx 1000 (0.10×B); the user asks for 800, and the proposed document must carry 800.
        let res = svc
            .propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
                ProposeGlobalMandateArgs {
                    based_on_proposal: None,
                    carry_over: None,
                    expected_base: None,
                    answers: Default::default(),
                    profile: Some(profile.clone()),
                    accept_scope_contradiction: None,
                    overrides: [("global.caps.per_tx".to_string(), "800".to_string())].into(),
                },
            ))
            .await
            .expect("preset + one named edit proposes");
        let body = text_of(&res);
        assert!(
            body.to_string().contains("800"),
            "the override must land in the proposal: {body}"
        );

        // The refusal: an id the interview does not know.
        let err = svc
            .propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
                ProposeGlobalMandateArgs {
                    based_on_proposal: None,
                    carry_over: None,
                    expected_base: None,
                    answers: Default::default(),
                    profile: Some(profile),
                    accept_scope_contradiction: None,
                    overrides: [("global.caps.pertx_typo".to_string(), "800".to_string())].into(),
                },
            ))
            .await
            .expect_err("an unknown field id must refuse, never be ignored");
        let msg = err.to_string();
        assert!(
            msg.contains("pertx_typo") && msg.contains("not an interview field"),
            "the refusal names the bad id: {msg}"
        );

        // Overrides without a profile refuse: the long form already holds the whole set.
        let err = svc
            .propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
                ProposeGlobalMandateArgs {
                    based_on_proposal: None,
                    carry_over: None,
                    expected_base: None,
                    answers: Default::default(),
                    profile: None,
                    accept_scope_contradiction: None,
                    overrides: [("global.caps.per_tx".to_string(), "800".to_string())].into(),
                },
            ))
            .await
            .expect_err("overrides require a profile");
        assert!(err.to_string().contains("requires `profile`"), "{err}");
    }

    /// A preset used to revise an active mandate keeps the active perp cap; the consequence line has no perp sentence; an explicit override still wins.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_preset_revision_through_the_tool_keeps_the_active_perp_cap() {
        use crate::tools::write_tools::ProposeGlobalMandateArgs;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Balanced,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut active =
            crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1).expect("derives");
        active.mandate.safes = vec!["demo".into(), "second".into()];
        active.global.caps.max_perp_leverage = Some("3.00".into());
        svc.pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");

        let propose = |overrides: std::collections::BTreeMap<String, String>| {
            let profile = profile.clone();
            let svc = &svc;
            async move {
                svc.propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
                    ProposeGlobalMandateArgs {
                        based_on_proposal: None,
                        carry_over: None,
                        expected_base: None,
                        answers: Default::default(),
                        profile: Some(profile),
                        accept_scope_contradiction: None,
                        overrides,
                    },
                ))
                .await
                .expect("a preset revision proposes")
            }
        };

        // The Balanced column says 2.00; the active 3.00 stays.
        let res = propose([("global.caps.per_tx".to_string(), "2000".to_string())].into()).await;
        let body = text_of(&res);
        let toml = body["message_to_sign"].to_string() + &body.to_string();
        assert!(toml.contains("3.00"), "the active cap is kept: {body}");
        assert!(!toml.contains("2.00"), "the column never lands: {body}");
        let line = body["consequence_line"].to_string().to_lowercase();
        assert!(!line.contains("perp"), "no perp sentence: {line}");

        // An explicit override still wins.
        let res = propose(
            [(
                "global.caps.max_perp_leverage".to_string(),
                "4.00".to_string(),
            )]
            .into(),
        )
        .await;
        let body = text_of(&res);
        assert!(body.to_string().contains("4.00"), "override wins: {body}");
    }

    /// Install-time debt-package guard, both directions: it refuses with the remedy, and a non-debt package under the same mandate does not trip it.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_debt_package_under_a_no_debt_mandate_refuses_at_install_and_names_the_remedy() {
        let dir = tempfile::tempdir().unwrap();
        let base = packages_service(dir.path()).await;

        // Staged integrations: the fixture template set, completed to the
        // shape `assets_present` demands.
        let staged = dir.path().join("integrations");
        std::fs::create_dir_all(staged.join("blueprints")).unwrap();
        std::fs::create_dir_all(staged.join("token-lists")).unwrap();
        std::fs::write(staged.join("token-lists/prod-token-list.json"), "{}").unwrap();
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/generic-templates/instructions"
        );
        std::fs::create_dir_all(staged.join("instructions")).unwrap();
        for f in std::fs::read_dir(fixture).unwrap() {
            let f = f.unwrap();
            std::fs::copy(f.path(), staged.join("instructions").join(f.file_name())).unwrap();
        }

        // A catalog that adds a DEBT package (its position's template
        // declares `is_debt: true`) beside the ordinary ones.
        let mut debt = on_mainnet(demo_manifest("dialectic/debtpkg", None));
        debt["chains"]["1"]["positions"][0]["instructionKey"] = serde_json::json!("debt-widget");
        sign_manifest(&mut debt, VECTORS_KEY);
        let starter = on_mainnet(content_only_manifest("dialectic/starter-kit"));
        let catalog = serde_json::json!({
            "schema_version": "1",
            "packages": [debt, starter],
        });
        let cat_path = dir.path().join("catalog-debt.json");
        std::fs::write(&cat_path, serde_json::to_string(&catalog).unwrap()).unwrap();

        let mut settings = base.settings();
        settings.packages.catalog_url = Some(cat_path.display().to_string());
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();

        // An active no-debt mandate, derived through the real path.
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };
        let doc = crate::policy::profile::derive(&profile, vec!["demo".into(), "second".into()], 1)
            .expect("derives");
        svc.pipeline()
            .mandates
            .activate_global(&doc)
            .expect("activates");

        // The refusal, naming the remedy.
        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/debtpkg".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect_err("a debt package under a no-debt mandate must refuse at install");
        let msg = err.to_string();
        assert!(
            msg.contains("allow_debt_positions = no") && msg.contains("debt-widget"),
            "the refusal names the mandate state and the debt key: {msg}"
        );
        assert!(
            msg.contains("propose_global_mandate"),
            "the refusal carries the mandate-revision remedy: {msg}"
        );
        assert!(
            svc.inner.packages.list("demo").unwrap().is_empty(),
            "a refused install leaves nothing behind"
        );

        // The mirror: a package with no debt leg under the same mandate is not refused by this guard (it may fail later for other reasons).
        let res = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/starter-kit".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await;
        if let Err(e) = res {
            assert!(
                !e.to_string().contains("allow_debt_positions = no"),
                "a non-debt package must not trip the debt guard: {e}"
            );
        }
    }

    /// The guard's error arm fails closed: a package whose instruction the pinned integrations cannot resolve is refused naming the key, never admitted as "not debt".
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_unclassifiable_instruction_under_a_no_debt_mandate_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let base = packages_service(dir.path()).await;

        let staged = dir.path().join("integrations");
        std::fs::create_dir_all(staged.join("blueprints")).unwrap();
        std::fs::create_dir_all(staged.join("token-lists")).unwrap();
        std::fs::write(staged.join("token-lists/prod-token-list.json"), "{}").unwrap();
        std::fs::create_dir_all(staged.join("instructions")).unwrap();
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/generic-templates/instructions"
        );
        for f in std::fs::read_dir(fixture).unwrap() {
            let f = f.unwrap();
            std::fs::copy(f.path(), staged.join("instructions").join(f.file_name())).unwrap();
        }

        // A package whose position names an instruction no tree at the pinned ref resolves.
        let mut ghost = on_mainnet(demo_manifest("dialectic/ghost", None));
        ghost["chains"]["1"]["positions"][0]["instructionKey"] =
            serde_json::json!("no-such-widget");
        sign_manifest(&mut ghost, VECTORS_KEY);
        let catalog = serde_json::json!({
            "schema_version": "1",
            "packages": [ghost],
        });
        let cat_path = dir.path().join("catalog-ghost.json");
        std::fs::write(&cat_path, serde_json::to_string(&catalog).unwrap()).unwrap();

        let mut settings = base.settings();
        settings.packages.catalog_url = Some(cat_path.display().to_string());
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();

        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };
        let doc = crate::policy::profile::derive(&profile, vec!["demo".into(), "second".into()], 1)
            .expect("derives");
        svc.pipeline()
            .mandates
            .activate_global(&doc)
            .expect("activates");

        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/ghost".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect_err("an unclassifiable instruction must fail CLOSED under a no-debt mandate");
        let msg = err.to_string();
        assert!(
            msg.contains("no-such-widget") && msg.contains("cannot be classified"),
            "the refusal names the unresolvable key: {msg}"
        );
        assert!(
            msg.contains("fail closed"),
            "and says which way it failed, so the reader knows nothing was admitted: {msg}"
        );
        assert!(
            svc.inner.packages.list("demo").unwrap().is_empty(),
            "nothing is registered on the fail-closed path"
        );
    }

    /// Ask contract, three directions: an unclassifiable installed position makes the middle precedence level unanswerable, so the silent derivation refuses (naming the package and the one-field remedy), while an explicit answer proposes unimpeded.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_unclassifiable_installed_position_asks_instead_of_deriving() {
        let dir = tempfile::tempdir().unwrap();
        let base = packages_service(dir.path()).await;

        // Staged integrations that resolve the fixture set — but NOT the
        // installed package's key below.
        let staged = dir.path().join("integrations");
        std::fs::create_dir_all(staged.join("blueprints")).unwrap();
        std::fs::create_dir_all(staged.join("token-lists")).unwrap();
        std::fs::write(staged.join("token-lists/prod-token-list.json"), "{}").unwrap();
        std::fs::create_dir_all(staged.join("instructions")).unwrap();
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/generic-templates/instructions"
        );
        for f in std::fs::read_dir(fixture).unwrap() {
            let f = f.unwrap();
            std::fs::copy(f.path(), staged.join("instructions").join(f.file_name())).unwrap();
        }
        let mut settings = base.settings();
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();

        // An installed package (registry-direct) whose key no tree resolves.
        let mut ghost = on_mainnet(demo_manifest("dialectic/ghost", None));
        ghost["chains"]["1"]["positions"][0]["instructionKey"] =
            serde_json::json!("no-such-widget");
        sign_manifest(&mut ghost, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(ghost).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/ghost".into(),
                    version: manifest.version.clone(),
                    installed_at_unix: 1_753_000_000,
                    api_key: None,
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();

        use crate::tools::write_tools::ProposeGlobalMandateArgs;
        let silent = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: None,
            no_review: false,
        };

        // (a) Silent + unclassifiable-installed: refusal naming the package and the field.
        let err = svc
            .propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
                ProposeGlobalMandateArgs {
                    based_on_proposal: None,
                    carry_over: None,
                    expected_base: None,
                    answers: Default::default(),
                    profile: Some(silent.clone()),
                    accept_scope_contradiction: None,
                    overrides: Default::default(),
                },
            ))
            .await
            .expect_err("silence cannot be derived over unreadable evidence");
        let msg = err.to_string();
        assert!(
            msg.contains("dialectic/ghost") && msg.contains("allow_debt"),
            "the refusal names the package and the one-field remedy: {msg}"
        );
        assert!(
            msg.contains("cannot be classified"),
            "and carries the classification error: {msg}"
        );

        // (b) Explicit answer + the same state: proposes unimpeded.
        let mut explicit = silent;
        explicit.allow_debt = Some(true);
        svc.propose_global_mandate(rmcp::handler::server::wrapper::Parameters(
            ProposeGlobalMandateArgs {
                based_on_proposal: None,
                carry_over: None,
                expected_base: None,
                answers: Default::default(),
                profile: Some(explicit),
                accept_scope_contradiction: None,
                overrides: Default::default(),
            },
        ))
        .await
        .expect("an explicit answer needs no classification");

        // (c) The classified evidence still flows: the collector reports the unclassifiable position without dropping what it could read.
        let (classified, unclassifiable) = svc.installed_debt_positions();
        assert_eq!(unclassifiable.len(), 1);
        assert_eq!(unclassifiable[0].package_id, "dialectic/ghost");
        assert!(
            classified.is_empty(),
            "nothing classifiable is installed in this fixture"
        );
    }

    /// A refused install leaves nothing behind: no registration persists.
    #[tokio::test]
    async fn a_refused_install_persists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        // Claim-false at L1 (unknown instruction key): the audit gate
        // refuses it without accept_issues.
        let res = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/badclaims".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await;
        assert!(res.is_err(), "the claim-false package must be refused");
        assert!(
            svc.inner.packages.list("demo").unwrap().is_empty(),
            "a refused install must leave no registration — a retry should meet a clean \
             slate, not a half-installed one"
        );
    }

    /// Two installed packages declaring different tolerances for one aggregator can never both be satisfied (the tolerance is stored per feed), so the second install is refused.
    #[tokio::test]
    async fn a_second_package_disagreeing_on_an_aggregator_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        // First install establishes the aggregator's tolerance.
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("the first package installs");

        // Forge a second package that reuses the SAME aggregator with a
        // different tolerance, and register it directly so the conflict is
        // between two installed records.
        let installed = svc.inner.packages.list("demo").unwrap();
        let first = installed
            .iter()
            .find(|p| p.package_id == "dialectic/usd-yield")
            .expect("installed");
        let agg = crate::packages::FeedRouteArgs::all_declared(
            &first.manifest,
            1,
            &crate::bridges::selection::BridgeScope::Published,
        )
        .first()
        .map(|(_, a)| a.feed1)
        .expect("the fixture declares a feed route on mainnet");

        let mut clash = first.clone();
        clash.package_id = "dialectic/clashing".into();
        if let Some(sec) = clash.manifest.chains.get_mut("1") {
            for r in sec.runtime_requirements.iter_mut() {
                if let Some(set) = r.set.as_mut()
                    && set.fn_sig.starts_with("setFeedRoute")
                    && set.args.len() >= 3
                {
                    set.args[2] = "999".into(); // same aggregator, other tolerance
                }
            }
        }
        clash.manifest.package_id = "dialectic/clashing".into();
        svc.inner.packages.install("demo", clash).unwrap();

        // Re-installing the ORIGINAL must now be refused: its declaration
        // contradicts the one already on record for that aggregator.
        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/usd-yield".into(),
                api_key: None,
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect_err("a cross-package tolerance conflict must block the install");
        let msg = err.to_string();
        assert!(msg.contains("shared price aggregator"), "{msg}");
        assert!(
            msg.contains(&agg.to_checksum(None)),
            "must name the aggregator: {msg}"
        );
        assert!(
            msg.contains("dialectic/clashing") && msg.contains("999"),
            "must name both claimants and their values: {msg}"
        );
        assert!(
            msg.contains("silently wins"),
            "must say why ordering cannot resolve it: {msg}"
        );
    }

    #[tokio::test]
    async fn list_packages_from_local_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let res = svc
            .list_packages(Parameters(ListPackagesArgs {
                strategy_type: None,
                asset: None,
                chain: None,
                tier: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        let ids: Vec<&str> = v["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["package_id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"dialectic/usd-yield") && ids.contains(&"dialectic/starter-kit"));
        // The tampered entry is rejected, never listed as installable.
        assert!(!ids.contains(&"dialectic/evil"));
        assert_eq!(v["rejected"].as_array().unwrap().len(), 1);
        // Chain filter: only mainnet packages remain.
        let res = svc
            .list_packages(Parameters(ListPackagesArgs {
                strategy_type: None,
                asset: None,
                chain: Some(1),
                tier: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert!(v["packages"].as_array().unwrap().iter().all(|p| {
            p["chains"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(1))
        }));
    }

    #[test]
    fn list_packages_args_accept_chain_name_or_id_string() {
        let a: ListPackagesArgs =
            serde_json::from_value(serde_json::json!({ "chain": "base" })).unwrap();
        assert_eq!(a.chain, Some(8453));
        let a: ListPackagesArgs =
            serde_json::from_value(serde_json::json!({ "chain": "8453" })).unwrap();
        assert_eq!(a.chain, Some(8453));
        let a: ListPackagesArgs =
            serde_json::from_value(serde_json::json!({ "chain": 8453 })).unwrap();
        assert_eq!(a.chain, Some(8453));
    }

    /// `get_package` lists the manifest's tokens per network, named from the token store under the Safe's own chain key.
    #[tokio::test]
    async fn get_package_lists_manifest_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .put_token_meta(
                "mainnet",
                "0x0000000000000000000000000000000000000bbb",
                Some("vB"),
                Some(6),
            )
            .unwrap();
        let res = svc
            .get_package(Parameters(GetPackageArgs {
                package_id: "dialectic/usd-yield".into(),
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        let tokens = v["tokens"].as_array().unwrap();
        // Only the declared positionTokens: the vars' asset address is not
        // listed on its own say-so.
        assert!(
            !tokens
                .iter()
                .any(|t| t["address"] == "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"),
            "{v}"
        );
        assert_eq!(tokens.len(), 2, "{v}");
        let vault = tokens
            .iter()
            .find(|t| t["address"] == "0x0000000000000000000000000000000000000aaa")
            .unwrap();
        assert_eq!(vault["chain_id"], 1, "{v}");
        assert_eq!(vault["used_by_positions"].as_array().unwrap().len(), 1);
        assert_eq!(vault["symbol"], serde_json::Value::Null);
        let named = tokens
            .iter()
            .find(|t| t["address"] == "0x0000000000000000000000000000000000000bbb")
            .unwrap();
        assert_eq!(named["symbol"], "vB");
        assert!(v["manifest"].is_object(), "existing fields unchanged");
    }

    #[tokio::test]
    async fn get_package_rejected_manifest_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let err = svc
            .get_package(Parameters(GetPackageArgs {
                package_id: "dialectic/evil".into(),
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("manifest rejected"), "{err}");
        let err = svc
            .get_package(Parameters(GetPackageArgs {
                package_id: "dialectic/none".into(),
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not found"), "{err}");
    }

    /// A package whose latest version its curator retired is listed under `no_longer_offered`, never `rejected`, and get_package and install_package refuse it with plain words and a typed code.
    #[tokio::test]
    async fn a_retired_package_is_no_longer_offered_on_every_surface() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let mut retired = on_mainnet(content_only_manifest("dialectic/borrow"));
        retired["version"] = serde_json::json!("0.11.10");
        sign_manifest(&mut retired, VECTORS_KEY);
        std::fs::write(
            dir.path().join("borrow.json"),
            serde_json::to_string(&retired).unwrap(),
        )
        .unwrap();
        let cat_path = dir.path().join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cat_path).unwrap()).unwrap();
        catalog["packages"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "package_id": "dialectic/borrow",
                "latest": "0.11.10",
                "versions": [{ "version": "0.11.10", "status": "deprecated", "manifest_url": "borrow.json" }],
            }));
        std::fs::write(&cat_path, serde_json::to_string_pretty(&catalog).unwrap()).unwrap();

        let v = text_of(
            &svc.list_packages(Parameters(ListPackagesArgs {
                strategy_type: None,
                asset: None,
                chain: None,
                tier: None,
            }))
            .await
            .unwrap(),
        );
        let listed = |key: &str| -> Vec<String> {
            v[key]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|p| p["package_id"].as_str().map(str::to_owned))
                .collect()
        };
        assert!(!listed("packages").contains(&"dialectic/borrow".to_string()));
        assert!(!listed("rejected").contains(&"dialectic/borrow".to_string()));
        // The fixture's one tampered entry is still the only rejection.
        assert_eq!(v["rejected"].as_array().unwrap().len(), 1);
        assert_eq!(listed("no_longer_offered"), vec!["dialectic/borrow"]);
        let row = &v["no_longer_offered"][0];
        assert_eq!(row["version"], "0.11.10");
        assert_eq!(row["status"], "deprecated");
        assert_eq!(row["note"], crate::packages::catalog::NO_LONGER_OFFERED);

        let words = "This package is no longer offered by its curator, so it can't be newly \
                     installed. Safes that already have it keep working.";
        let err = svc
            .get_package(Parameters(GetPackageArgs {
                package_id: "dialectic/borrow".into(),
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, words);
        let data = err.data.as_ref().expect("typed data");
        assert_eq!(data["code"], "package_no_longer_offered");
        assert_eq!(data["retry"], false);

        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/borrow".into(),
                api_key: None,
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap_err();
        assert_eq!(err.message, words, "{err:?}");
        let data = err.data.as_ref().expect("typed data");
        assert_eq!(data["code"], "package_no_longer_offered");
        assert_eq!(data["retry"], false);
    }

    /// A remote catalog is trusted only through its envelope signature and the `manifest_sha256` each row pins. These serve an index catalog from a loopback curator and tamper with one thing at a time.
    mod remote_catalog_verification {
        use super::*;
        use sha2::Digest;

        /// Validly signed starter-kit manifest bytes at `version`.
        fn starter_bytes(version: &str, name: &str) -> String {
            let mut v = on_mainnet(content_only_manifest("dialectic/starter-kit"));
            v["version"] = serde_json::json!(version);
            v["metadata"]["name"] = serde_json::json!(name);
            sign_manifest(&mut v, VECTORS_KEY);
            serde_json::to_string_pretty(&v).unwrap()
        }

        fn sha256_hex(bytes: &str) -> String {
            format!("{:x}", sha2::Sha256::digest(bytes.as_bytes()))
        }

        /// A signed index catalog naming starter-kit `latest` with the
        /// given pinned hash.
        fn signed_index(latest: &str, pinned_sha: &str) -> serde_json::Value {
            let mut v = serde_json::json!({
                "schema_version": "1",
                "curator": { "id": "dialectic", "pubkey": crate::packages::test_support::VECTORS_ADDR },
                "generated_at": "2026-09-20T15:00:12Z",
                "packages": [{
                    "package_id": "dialectic/starter-kit",
                    "latest": latest,
                    "versions": [{
                        "version": latest,
                        "status": "active",
                        "manifest_url": "packages/starter-kit/manifest.json",
                        "manifest_sha256": pinned_sha,
                    }],
                }],
            });
            crate::packages::test_support::signed_catalog_fixture(
                &mut v,
                "makina-package-catalog/1/catalog",
            );
            v
        }

        /// Serve `catalog` at /v1/catalog and `manifest` at the row's URL,
        /// and point the fixture service at it.
        async fn serve(svc: &Service, catalog: serde_json::Value, manifest: String) {
            let app = axum::Router::new()
                .route(
                    "/v1/catalog",
                    axum::routing::get(move || {
                        let c = catalog.clone();
                        async move { axum::Json(c) }
                    }),
                )
                .route(
                    "/v1/packages/starter-kit/manifest.json",
                    axum::routing::get(move || {
                        let m = manifest.clone();
                        async move { m }
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            svc.inner.settings.write().unwrap().packages.catalog_url =
                Some(format!("{origin}/v1/catalog"));
        }

        async fn list(svc: &Service) -> Result<serde_json::Value, McpError> {
            svc.list_packages(Parameters(ListPackagesArgs {
                strategy_type: None,
                asset: None,
                chain: None,
                tier: None,
            }))
            .await
            .map(|r| text_of(&r))
        }

        async fn install(svc: &Service) -> Result<CallToolResult, McpError> {
            svc.install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/starter-kit".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
        }

        fn nothing_installed(svc: &Service) {
            assert!(
                svc.inner.packages.list("demo").unwrap().is_empty(),
                "a package was installed from an unverified catalog"
            );
        }

        #[tokio::test]
        async fn an_untampered_signed_catalog_lists_and_installs() {
            let dir = tempfile::tempdir().unwrap();
            let svc = packages_service(dir.path()).await;
            let bytes = starter_bytes("1.0.0", "Starter Kit");
            serve(&svc, signed_index("1.0.0", &sha256_hex(&bytes)), bytes).await;

            let v = list(&svc).await.expect("a verified catalog lists");
            assert_eq!(
                v["packages"][0]["package_id"], "dialectic/starter-kit",
                "{v}"
            );
            assert_eq!(v["rejected"], serde_json::json!([]), "{v}");
            install(&svc).await.expect("a verified catalog installs");
            assert_eq!(svc.inner.packages.list("demo").unwrap().len(), 1);
        }

        #[tokio::test]
        async fn a_tampered_catalog_signature_is_refused_by_list_and_install() {
            let dir = tempfile::tempdir().unwrap();
            let svc = packages_service(dir.path()).await;
            let bytes = starter_bytes("1.0.0", "Starter Kit");
            let mut catalog = signed_index("1.0.0", &sha256_hex(&bytes));
            // The host edits the envelope after signing.
            catalog["generated_at"] = serde_json::json!("2026-09-27T00:00:00Z");
            serve(&svc, catalog, bytes).await;

            let err = list(&svc).await.expect_err("tampered catalog listed");
            assert_eq!(
                err.data.as_ref().and_then(|d| d["code"].as_str()),
                Some("catalog_unverified"),
                "{err:?}"
            );
            let msg = err.message.to_string();
            assert!(msg.contains("could not be verified"), "{msg}");
            let err = install(&svc).await.expect_err("tampered catalog installed");
            assert!(
                err.message.contains("could not be verified"),
                "{}",
                err.message
            );
            nothing_installed(&svc);
        }

        /// A host catalog whose curator has no pin is refused with the remedy that helps (pin it, or use a local file), never "try again later".
        #[tokio::test]
        async fn an_unpinned_host_catalog_says_how_to_trust_it() {
            let dir = tempfile::tempdir().unwrap();
            let svc = packages_service(dir.path()).await;
            let bytes = starter_bytes("1.0.0", "Starter Kit");
            let mut catalog = signed_index("1.0.0", &sha256_hex(&bytes));
            catalog["curator"]["id"] = serde_json::json!("newcurator");
            crate::packages::test_support::signed_catalog_fixture(
                &mut catalog,
                "makina-package-catalog/1/catalog",
            );
            serve(&svc, catalog, bytes).await;
            let err = list(&svc).await.expect_err("unpinned catalog listed");
            // Typed, so the owner page never shows these words.
            assert_eq!(
                err.data.as_ref().and_then(|d| d["code"].as_str()),
                Some("catalog_unpinned"),
                "{err:?}"
            );
            let msg = err.message.to_string();
            assert!(msg.contains("newcurator"), "{msg}");
            assert!(msg.contains("[packages.trusted_curators]"), "{msg}");
            assert!(msg.contains("local catalog file"), "{msg}");
            assert!(!msg.to_lowercase().contains("try again"), "{msg}");
            nothing_installed(&svc);
        }

        /// A validly signed catalog whose row pins other bytes than the host serves; the served manifest is itself validly signed with the named version, so only the pinned hash sees the swap.
        #[tokio::test]
        async fn a_manifest_that_does_not_match_its_pinned_hash_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let svc = packages_service(dir.path()).await;
            let published = starter_bytes("1.0.0", "Starter Kit");
            let older_build = starter_bytes("1.0.0", "Starter Kit (older build)");
            serve(
                &svc,
                signed_index("1.0.0", &sha256_hex(&published)),
                older_build,
            )
            .await;

            let v = list(&svc).await.expect("the catalog itself verifies");
            assert_eq!(v["packages"], serde_json::json!([]), "{v}");
            let reason = v["rejected"][0]["reason"].as_str().unwrap_or_default();
            assert!(reason.contains("manifest_sha256"), "{v}");
            install(&svc)
                .await
                .expect_err("mismatched manifest installed");
            nothing_installed(&svc);
        }

        /// A host catalog must pin every manifest it names; a row with no
        /// hash has nothing to check the bytes against.
        #[tokio::test]
        async fn a_remote_row_without_a_pinned_hash_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let svc = packages_service(dir.path()).await;
            let bytes = starter_bytes("1.0.0", "Starter Kit");
            let mut catalog = signed_index("1.0.0", "unused");
            catalog["packages"][0]["versions"][0]
                .as_object_mut()
                .unwrap()
                .remove("manifest_sha256");
            crate::packages::test_support::signed_catalog_fixture(
                &mut catalog,
                "makina-package-catalog/1/catalog",
            );
            serve(&svc, catalog, bytes).await;

            let v = list(&svc).await.expect("the catalog itself verifies");
            assert_eq!(v["packages"], serde_json::json!([]), "{v}");
            let reason = v["rejected"][0]["reason"].as_str().unwrap_or_default();
            assert!(reason.contains("without a manifest_sha256"), "{v}");
            install(&svc)
                .await
                .expect_err("unpinned manifest installed");
            nothing_installed(&svc);
        }

        /// Downgrade: the host serves an older, validly signed version at the row's URL; the pinned hash refuses it before its contents are used.
        #[tokio::test]
        async fn a_downgrade_to_another_signed_version_is_refused_by_the_pinned_hash() {
            let dir = tempfile::tempdir().unwrap();
            let svc = packages_service(dir.path()).await;
            let published = starter_bytes("1.0.1", "Starter Kit");
            let older = starter_bytes("1.0.0", "Starter Kit");
            serve(&svc, signed_index("1.0.1", &sha256_hex(&published)), older).await;

            let v = list(&svc).await.expect("the catalog itself verifies");
            assert_eq!(v["packages"], serde_json::json!([]), "{v}");
            let reason = v["rejected"][0]["reason"].as_str().unwrap_or_default();
            assert!(reason.contains("manifest_sha256"), "{v}");
            install(&svc)
                .await
                .expect_err("downgraded manifest installed");
            nothing_installed(&svc);
        }
    }

    /// Audit gate: a validly signed package with a claim-false audit finding is refused without accept_issues; with it, install proceeds and the audit rides along. Unverified-only results never block.
    #[tokio::test]
    async fn install_gate_blocks_claim_false_until_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/badclaims".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect_err("hard audit issue must block install");
        let msg = err.to_string();
        assert!(msg.contains("HARD"), "{msg}");
        assert!(msg.contains("duplicate_position_id"), "{msg}");
        let res = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/badclaims".into(),
                api_key: None,
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect("accept_issues overrides, loudly");
        let v = text_of(&res);
        assert_eq!(v["audit"]["verdict"], "issues");
        assert!(v["audit"]["hard_issues"].as_u64().unwrap() >= 1);
    }

    /// audit_package standalone: names the layers; RPC-dead venue checks
    /// are unverified, never failures.
    /// Explicit integration acceptance against independently staged real public commits.
    /// Input JSON: {catalog, curator_pin, staged_sources}; catalog is a locally signed
    /// fixture. Does not fetch source repositories or install anything.
    #[tokio::test]
    #[ignore = "requires explicit locally signed catalog and offline source checkouts"]
    async fn offline_audit_real_sources_acceptance() {
        let input: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::env::var("ORBIT_OFFLINE_AUDIT_INPUT").expect("explicit acceptance input"),
            )
            .unwrap(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.packages.catalog_url = Some(input["catalog"].as_str().unwrap().into());
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                input["curator_pin"].as_str().unwrap().parse().unwrap(),
            );
        }
        let mut reports = vec![];
        let ids: Vec<String> = input
            .get("package_ids")
            .map(|v| serde_json::from_value(v.clone()).unwrap())
            .unwrap_or_else(|| {
                vec![
                    "dialectic/hyperliquid-perps".into(),
                    "dialectic/basic-ops-subscribe".into(),
                ]
            });
        for id in ids {
            let result = svc
                .audit_package(Parameters(AuditPackageArgs {
                    package_id: id,
                    machine: None,
                    api_key: None,
                    depth: None,
                    staged_sources: Some(
                        serde_json::from_value(input["staged_sources"].clone()).unwrap(),
                    ),
                }))
                .await
                .unwrap();
            let report = text_of(&result);
            assert_eq!(report["offline_composability"]["passed"], true, "{report}");
            assert!(
                report["offline_composability"]["sections_transpiled"]
                    .as_u64()
                    .unwrap()
                    > 0,
                "{report}"
            );
            reports.push(report);
        }
        std::fs::write(
            std::env::var("ORBIT_OFFLINE_AUDIT_OUTPUT").expect("explicit evidence output"),
            serde_json::to_vec_pretty(&reports).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn offline_audit_keeps_signature_gate_before_source_validation() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let err = svc
            .audit_package(Parameters(AuditPackageArgs {
                package_id: "dialectic/evil".into(),
                machine: None,
                api_key: None,
                depth: None,
                staged_sources: Some(vec![]),
            }))
            .await
            .expect_err("tampered catalog manifest must not reach compilation");
        assert!(!err.to_string().contains("staged_sources"), "{err}");
        assert!(
            err.to_string().to_lowercase().contains("signature"),
            "{err}"
        );
        let err = svc
            .audit_package(Parameters(AuditPackageArgs {
                package_id: "dialectic/usd-yield".into(),
                machine: None,
                api_key: None,
                depth: None,
                staged_sources: Some(vec![]),
            }))
            .await
            .expect_err("explicit missing sources must refuse, not skip compilation");
        assert!(err.to_string().contains("staged_sources"), "{err}");
    }

    #[tokio::test]
    async fn audit_package_reports_layers_and_rpc_honesty() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let res = svc
            .audit_package(Parameters(AuditPackageArgs {
                package_id: "dialectic/usd-yield".into(),
                machine: None,
                api_key: None,
                depth: None,
                staged_sources: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        // Dead RPC + dead feed endpoint: venue + feed claims unverified,
        // no hard issues fabricated from transport noise.
        assert_eq!(v["hard_issues"], 0, "{v}");
        assert!(
            v["unverified_note"]
                .as_str()
                .unwrap_or_default()
                .contains("audit checks or limitations remain unverified"),
            "{v}"
        );
        for layer in [
            "l1_hygiene",
            "l2_venues",
            "l3_feed",
            "l4_machine_fit",
            "l5_accounting",
        ] {
            assert!(v["layers"].get(layer).is_some(), "missing {layer}: {v}");
        }
    }

    /// No safe: L4/L5 explicitly skipped (no default-context safe assumed); wrong-chain safe: named chain_mismatch, never a vacuous 0/0.
    /// Verdict is partially_verified when venues could not be checked (dead RPC here), never presented as clean.
    #[tokio::test]
    async fn audit_safe_less_and_chain_mismatch_are_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        // Safe-less: the fixture service HAS a default context machine —
        // omitting safe must NOT fall back to it.
        let res = svc
            .audit_package(Parameters(AuditPackageArgs {
                package_id: "dialectic/usd-yield".into(),
                machine: None,
                api_key: None,
                depth: None,
                staged_sources: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert!(v["note"].as_str().unwrap().contains("safe-less"), "{v}");
        assert!(v["safe"].is_null(), "{v}");
        // Fixture ids are non-uint (warns) → verdict is "issues"; the
        // Summary keeps mixed checks separate from declared positions;
        // it is never "solid" while venues are unchecked.
        assert_ne!(v["verdict"], "solid", "{v}");
        assert!(
            v["summary"]
                .as_str()
                .unwrap()
                .contains("2 L2 audit checks or limitations remain unverified. The manifest declares 2 positions."),
            "{v}"
        );
        // This Orbit's missing integrations copy is its own setup, listed apart from `unverified`.
        let here = v["layers"]["l2_venues"]["not_checked_here"][0]
            .as_str()
            .unwrap();
        assert!(here.contains("not a finding about the package"), "{here}");
        assert!(
            !serde_json::to_string(&v["layers"]["l2_venues"]["unverified"])
                .unwrap()
                .contains("integrations"),
            "{v}"
        );
        let l4 = v["layers"]["l4_machine_fit"]["unverified"][0]
            .as_str()
            .unwrap();
        assert!(l4.contains("no safe supplied"), "{l4}");

        // base-only package audited against the mainnet demo machine.
        let res = svc
            .audit_package(Parameters(AuditPackageArgs {
                package_id: "dialectic/base-only".into(),
                machine: Some("demo".into()),
                api_key: None,
                depth: None,
                staged_sources: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        let issues = serde_json::to_string(&v["layers"]["l4_machine_fit"]["issues"]).unwrap();
        assert!(issues.contains("chain_mismatch"), "{v}");
        assert!(issues.contains("NOT meaningful"), "{v}");
    }

    /// Every install answers "were you charged?", with a different sentence per case: content-only package (nothing to buy), feed-bearing with a caller-supplied `api_key` (no purchase needed), feed-bearing with neither (the build would buy but the fixture configures no signer).
    #[tokio::test]
    async fn catalog_payment_survives_a_content_only_install_without_a_second_purchase() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let manifest = crate::packages::verify_manifest(&on_mainnet(content_only_manifest(
            "dialectic/starter-kit",
        )))
        .unwrap();
        let cfg = svc.machine_cfg("demo").unwrap();
        let paid = crate::install_mint::Report::minted_key(
            crate::install_mint::Minted {
                key_id: "local-test".into(),
                last4: "test".into(),
                key_state: crate::curator_mint::KeyState::Confirmed,
            },
            crate::install_mint::Context {
                package_id: &manifest.package_id,
                curator: "dialectic",
                chain: "mainnet",
                safe: None,
            },
        );
        let expected = paid.to_json();
        let report = svc
            .buy_curator_credential(&manifest, &cfg, 1, false, true, Some(paid))
            .await;
        assert_eq!(
            report.to_json(),
            expected,
            "a catalog payment must not become the content-only skip"
        );
        assert!(report.minted().is_some() && report.allows_persist());
        let repeat = svc
            .buy_curator_credential(&manifest, &cfg, 1, false, true, None)
            .await;
        assert!(
            repeat.minted().is_none(),
            "the next install must not reuse a prior call's mint"
        );
    }

    #[tokio::test]
    async fn every_install_says_whether_it_spent_operator_funds() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;

        let install = async |pkg: &str, key: Option<&str>| {
            svc.install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: pkg.into(),
                api_key: key.map(str::to_string),
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
        };

        let content_only = text_of(
            &install("dialectic/starter-kit", None)
                .await
                .expect("starter-kit has no feed on this chain and must still install"),
        )["curator_credential"]
            .clone();
        let with_key = text_of(
            &install("dialectic/usd-yield", Some("k-1"))
                .await
                .expect("a caller-supplied key skips the mint"),
        )["curator_credential"]
            .clone();
        let _ = svc.inner.credentials.forget("dialectic");
        let would_buy = install("dialectic/usd-yield", None)
            .await
            .expect_err("a required mint that cannot run must refuse persist");

        for c in [&content_only, &with_key] {
            assert!(
                !c.is_null(),
                "every successful install must carry the block: {c}"
            );
            assert_eq!(c["charged"], serde_json::json!(false), "{c}");
            assert!(c["receipt"].is_null(), "no money moved, so no receipt: {c}");
            assert!(
                c["note"].as_str().unwrap().contains("nothing was charged"),
                "{c}"
            );
        }

        assert!(
            content_only["note"]
                .as_str()
                .unwrap()
                .contains("no data feed"),
            "{content_only}"
        );
        assert!(
            with_key["note"].as_str().unwrap().contains("`api_key`"),
            "{with_key}"
        );

        let note = would_buy.message.to_string();
        // Ethereum mainnet has no credential rail: the refusal is the person's
        // sentence with a typed code, not agent tool names.
        assert!(note.contains("issued on Base"), "{note}");
        assert!(!note.contains("get_credential_quote"), "{note}");
        assert!(note.contains("no payment"), "{note}");
        assert_eq!(
            would_buy.data.as_ref().map(|d| d["code"].clone()),
            Some(serde_json::json!("credential_setup_required"))
        );
        // Both builds say the same thing on a network without a credential rail:
        // the person's sentence, never a build-specific tool instruction.
        assert!(!note.contains("READ-ONLY build"), "{note}");
    }

    /// The shipped default (the feed's catalog) and a git-hosted URL behave
    /// alike: refused without a key, never read anonymously, and read from
    /// the feed with the stored key once one exists.
    // The normal build's read at the feed; a test build refuses that remap (catalog.rs
    // `fixtures_remap_tests`).
    #[cfg(not(feature = "acceptance-fixtures"))]
    #[tokio::test]
    async fn a_git_catalog_is_not_fetched_until_a_key_exists() {
        let dir = tempfile::tempdir().unwrap();
        let default = crate::packages::catalog::default_catalog_url();
        let git = "https://raw.githubusercontent.com/example/catalog/main/catalog.json";
        let svc = offline_service_with(dir.path(), |s| {
            s.packages.catalog_url = Some(default.clone());
        })
        .await;
        for configured in [default.as_str(), git] {
            let err = svc
                .effective_catalog_fetch(configured, None)
                .expect_err("the feed or a git catalog without a key must refuse");
            assert!(
                if cfg!(feature = "write") {
                    err.message
                        .contains("sets up the free access key by itself")
                        && !err.message.contains("WETH")
                        && !err.message.contains("operator payer")
                } else {
                    err.message.contains("READ-ONLY")
                        && err.message.contains("register-api-key")
                        && err.message.contains("use a build that can sign")
                        && err
                            .message
                            .contains("sets up the free access key by itself")
                        && !err.message.contains("operator payer")
                        && !err.message.contains("acquire_credential")
                },
                "{configured}: {}",
                err.message
            );
        }

        let demo: alloy::primitives::Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        // Another curator's key, even one accepted at the feed's origin, is
        // never used for the Dialectic catalog.
        svc.inner
            .credentials
            .store(
                "acme",
                "acme-key",
                crate::packages::catalog::DIALECTIC_FEED_ENDPOINT,
                1,
                Some(demo),
            )
            .unwrap();
        for configured in [default.as_str(), git] {
            assert!(
                svc.effective_catalog_fetch(configured, None).is_err(),
                "{configured}: read with another curator's key"
            );
        }
        svc.inner
            .credentials
            .store(
                "dialectic",
                "test-fixture-key",
                crate::packages::catalog::DIALECTIC_FEED_ENDPOINT,
                1,
                Some(demo),
            )
            .unwrap();
        for configured in [default.as_str(), git] {
            let (url, bearer) = svc.effective_catalog_fetch(configured, None).unwrap();
            assert_eq!(url, "https://feed.dialectic.com/v1/catalog", "{configured}");
            assert_eq!(bearer.as_deref(), Some("test-fixture-key"), "{configured}");
        }
    }

    #[tokio::test]
    async fn install_package_registers_and_cross_checks() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        svc.record_role(crate::single_instance::Role::Acting {
            lock_path: dir.path().join("kit.lock"),
        });
        let res = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None, // default context resolves to demo
                package_id: "dialectic/usd-yield".into(),
                api_key: Some("k-1".into()),
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert_eq!(v["installed"]["package_id"], "dialectic/usd-yield");
        // Registration is claimed, liveness is NOT (one-shot hosts).
        let fp = v["installed"]["feed_poller"].as_str().unwrap();
        assert!(fp.starts_with("registered"), "{fp}");
        assert!(fp.contains("persistent MCP host"), "{fp}");
        // The demo rootfile shares no position ids with the package: the
        // cross-check must say so loudly (not composed yet), and the
        // rootfile's own positions are ungoverned.
        assert!(v["cross_check"]["governed"].as_array().unwrap().is_empty());
        assert_eq!(
            v["cross_check"]["not_in_rootfile"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // The uniswap fixture rootfile has no accounting positions, so the
        // ungoverned set is present but empty (covered non-trivially in
        // packages::provenance tests).
        assert!(v["cross_check"]["ungoverned_rootfile"].is_array());
        assert!(v["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str()
                .unwrap()
                .contains("NONE of this package's positions")
        }));
        // The surfaced vocabulary is `access`, not `subscription`; this legacy manifest declares no min_tier but requires a paid entitlement.
        assert_eq!(v["access"]["requires_paid_entitlement"], true);
        assert!(v["access"]["min_tier"].is_null());
        assert_eq!(v["recommended_mandate"]["basis"], "nav_pct");
        // Registry persisted + provenance rebuilt.
        assert_eq!(svc.inner.packages.list("demo").unwrap().len(), 1);
        // The install keeps the curator-signed bytes, and they verify again against the pin later.
        let stored = &svc.inner.packages.list("demo").unwrap()[0];
        assert!(stored.signed_manifest.is_some());
        assert!(matches!(
            stored.pinned_trust(&svc.settings().packages.trusted_curators),
            crate::packages::registry::InstallTrust::Pinned(_)
        ));
        let prov = svc.inner.provenance.read().unwrap();
        assert!(!prov.get("demo").unwrap().feed_packages.is_empty());
    }

    /// A catalog package whose curator has no pin (self-signed) is listed as integrity-only and refused at install; nothing is written.
    #[tokio::test]
    async fn an_unpinned_self_signed_package_is_refused_at_install() {
        use alloy::signers::local::PrivateKeySigner;
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let other: PrivateKeySigner = crate::packages::test_support::OTHER_KEY.parse().unwrap();
        let mut rogue = content_only_manifest("someone/starter");
        let chain = rogue["chains"]["8453"].take();
        rogue["chains"] = serde_json::json!({ "1": chain });
        rogue["metadata"]["chains"] = serde_json::json!([1]);
        rogue["curator"] = serde_json::json!({"id": "someone-new",
            "pubkey": other.address(), "url": "https://example.invalid"});
        sign_manifest(&mut rogue, crate::packages::test_support::OTHER_KEY);
        let cat_path = dir.path().join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cat_path).unwrap()).unwrap();
        catalog["packages"].as_array_mut().unwrap().push(rogue);
        std::fs::write(&cat_path, catalog.to_string()).unwrap();

        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "someone/starter".into(),
                api_key: None,
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect_err("an unpinned curator is not installable");
        let msg = err.to_string();
        assert!(msg.contains("was not installed"), "{msg}");
        assert!(msg.contains("not one Orbit trusts"), "{msg}");
        assert!(svc.inner.packages.list("demo").unwrap().is_empty());
    }

    fn legacy_starter_kit(
        content_hash: Option<String>,
    ) -> crate::packages::registry::InstalledPackage {
        let v = on_mainnet(content_only_manifest("dialectic/starter-kit"));
        let manifest = crate::packages::verify_manifest(&v).unwrap();
        crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 1,
            api_key: None,
            manifest,
            content_hash,
            signed_manifest: None,
        }
    }

    /// Migration: the next catalog read Orbit makes anyway completes an earlier-Orbit install that matches it exactly, with no reinstall, owner step or Safe change.
    #[tokio::test]
    async fn a_matching_legacy_install_is_verified_on_the_next_catalog_read() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let hash = crate::packages::raw_manifest_content_hash(&on_mainnet(content_only_manifest(
            "dialectic/starter-kit",
        )));
        svc.inner
            .packages
            .install("demo", legacy_starter_kit(hash))
            .unwrap();
        assert_eq!(svc.installs_needing_recheck(&svc.settings()).len(), 1);
        let v = text_of(
            &svc.list_packages(Parameters(
                serde_json::from_value(serde_json::json!({})).unwrap(),
            ))
            .await
            .unwrap(),
        );
        let trusted = svc.settings().packages.trusted_curators.clone();
        assert!(matches!(
            svc.inner.packages.list("demo").unwrap()[0].pinned_trust(&trusted),
            crate::packages::registry::InstallTrust::Pinned(_)
        ));
        assert!(v["needs_recheck"].as_array().unwrap().is_empty(), "{v}");
        assert!(svc.installs_needing_recheck(&svc.settings()).is_empty());
    }

    /// A content hash that differs from the catalog's is never adopted: the
    /// install stays "needs re-check", shown plainly with its next step.
    #[tokio::test]
    async fn a_mismatched_legacy_install_stays_needs_recheck_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        svc.inner
            .packages
            .install(
                "demo",
                legacy_starter_kit(Some(format!(
                    "{:?}",
                    alloy::primitives::B256::repeat_byte(7)
                ))),
            )
            .unwrap();
        let v = text_of(
            &svc.list_packages(Parameters(
                serde_json::from_value(serde_json::json!({})).unwrap(),
            ))
            .await
            .unwrap(),
        );
        let row = v["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["package_id"] == "dialectic/starter-kit")
            .unwrap();
        assert_eq!(
            row["needs_recheck_on"],
            serde_json::json!(["demo"]),
            "{row}"
        );
        let recheck = &v["needs_recheck"][0];
        assert_eq!(recheck["state"], "needs_recheck");
        let msg = recheck["message"].as_str().unwrap();
        assert!(crate::packages::registry::is_reverification(msg), "{msg}");
        assert!(matches!(
            svc.inner.packages.list("demo").unwrap()[0]
                .pinned_trust(&svc.settings().packages.trusted_curators),
            crate::packages::registry::InstallTrust::NeedsReverification
        ));
    }

    /// The send path never reads the catalog: with a matching catalog
    /// configured, a send-route lookup still refuses an unverified legacy
    /// install with the plain message and leaves the record untouched.
    #[tokio::test]
    async fn the_send_path_never_fetches_to_reverify() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let hash = crate::packages::raw_manifest_content_hash(&on_mainnet(content_only_manifest(
            "dialectic/starter-kit",
        )));
        svc.inner
            .packages
            .install("demo", legacy_starter_kit(hash))
            .unwrap();
        let settings = svc.settings();
        assert!(
            crate::bridges::metadata::route_for_machine(
                &settings,
                "demo",
                &crate::bridges::selection::BridgeScope::Published,
                8453
            )
            .is_err()
        );
        assert!(
            svc.inner.packages.list("demo").unwrap()[0]
                .signed_manifest
                .is_none(),
            "a send-route lookup must not complete the record"
        );
    }

    /// A record an earlier Orbit wrote without signed bytes is healed by installing it again: one agent call, no owner step.
    #[tokio::test]
    async fn installing_again_heals_a_legacy_record() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let mut v = on_mainnet(content_only_manifest("dialectic/starter-kit"));
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest = crate::packages::verify_manifest(&v).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 1,
                    api_key: None,
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let trusted = svc.settings().packages.trusted_curators.clone();
        assert!(matches!(
            svc.inner.packages.list("demo").unwrap()[0].pinned_trust(&trusted),
            crate::packages::registry::InstallTrust::NeedsReverification
        ));
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        let listed = svc.inner.packages.list("demo").unwrap();
        assert_eq!(listed.len(), 1);
        assert!(matches!(
            listed[0].pinned_trust(&trusted),
            crate::packages::registry::InstallTrust::Pinned(_)
        ));
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn setup_inline_feed_fetch_works_without_a_primary_and_preserves_failed_freshness() {
        use alloy::signers::{SignerSync, local::PrivateKeySigner};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mut raw = demo_manifest("dialectic/usd-yield", Some(&endpoint));
        sign_manifest(&mut raw, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(raw).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: Some("disposable-test-credential".into()),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let mut payload = serde_json::json!({
            "schema_version": "1", "position_id": POS_A, "chain_id": 8453,
            "as_of": chrono::Utc::now().to_rfc3339(), "ttl_s": 300, "risk_status": "normal",
        });
        let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
        let message = format!(
            "{}\n{}",
            crate::feed::DOMAIN_POSITION,
            serde_jcs::to_string(&payload).unwrap()
        );
        payload["signature"] = serde_json::json!(
            signer
                .sign_message_sync(message.as_bytes())
                .unwrap()
                .to_string()
        );
        let body = serde_json::json!({"positions": [payload]}).to_string();
        let responder = tokio::spawn(async move {
            for (status, body) in [
                ("200 OK", body),
                ("401 Unauthorized", "{}".into()),
                ("402 Payment Required", "{}".into()),
                ("200 OK", "{\"positions\":[]}".into()),
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0u8; 8192];
                let n = socket.read(&mut bytes).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..n]);
                assert!(
                    request
                        .to_lowercase()
                        .contains("authorization: bearer disposable-test-credential")
                );
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        assert!(svc.inner.feed_pollers.lock().unwrap().is_empty());
        svc.refresh_setup_feeds("demo").await;
        let first = svc.inner.feed.get("demo", "dialectic/usd-yield").unwrap();
        assert!(first.last_success_unix.is_some());
        assert!(first.positions.contains_key(POS_A));
        assert!(svc.inner.feed_pollers.lock().unwrap().is_empty());
        svc.record_role(crate::single_instance::Role::Observing {
            holder_pid: 1,
            reason: String::new(),
        });
        let stale_time = chrono::Utc::now().timestamp() - 10_000;
        let mut stale = first;
        stale.last_success_unix = Some(stale_time);
        svc.inner
            .feed
            .insert_package_for_test("demo", "dialectic/usd-yield", stale);
        // A 402 is stated as the feed refusing access (HTTP 402).
        for expected_error in ["401", "HTTP 402", "0 usable"] {
            svc.refresh_setup_feeds("demo").await;
            let failed = svc.inner.feed.get("demo", "dialectic/usd-yield").unwrap();
            assert_eq!(failed.last_success_unix, Some(stale_time));
            assert!(
                failed
                    .last_error
                    .as_deref()
                    .unwrap()
                    .contains(expected_error)
            );
            assert!(failed.age_s(chrono::Utc::now().timestamp()).unwrap() >= 10_000);
            // A refusal holds the feed's requests; end the window so the next refresh asks again.
            svc.inner.feed.holds().resume(
                "demo",
                "dialectic/usd-yield",
                chrono::Utc::now().timestamp(),
            );
        }
        responder.await.unwrap();
        assert!(svc.inner.feed_pollers.lock().unwrap().is_empty());
    }

    /// No feed endpoint survives in `verify_setup`'s market-data `last_error` (a curator-chosen endpoint can carry an access key in its path).
    /// `dialectic/base-only` declares no exposure-increasing verb, so its freshness resolves without a mandate and `market_data_check` gets its `fix`.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn verify_setup_names_no_endpoint_in_a_feed_s_last_error() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;

        // Nothing answers this port: the fetch fails fast and deterministically
        // (connection refused), with the request URL — fake key included —
        // embedded verbatim in the resulting error, same as a live RPC failure.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead = format!("http://{}/v2/SECRETKEY123", listener.local_addr().unwrap());
        drop(listener);

        let mut manifest = demo_manifest("dialectic/base-only", Some(&dead));
        manifest["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(POS_A);
        manifest["chains"]["8453"]["positions"][1]["positionId"] = serde_json::json!(POS_B);
        manifest["directions"] = serde_json::json!({ "harvest": "neutral" });
        sign_manifest(&mut manifest, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(manifest).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: Some("disposable-test-credential".into()),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        svc.rebuild_provenance();

        let v = text_of(
            &svc.verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap(),
        );
        let market = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["requirement"] == "market_data_served")
            .unwrap_or_else(|| panic!("market_data_served check missing: {v}"));
        let feeds = market["fix"]["params"]["feeds"]
            .as_array()
            .unwrap_or_else(|| panic!("no fix.params.feeds — freshness was not Missing: {market}"));
        let obs = feeds
            .iter()
            .find(|f| f["package_id"] == "dialectic/base-only")
            .unwrap_or_else(|| panic!("no observation for the installed package: {feeds:?}"));
        let last_error = obs["last_error"].as_str().unwrap_or_default();
        assert!(
            !last_error.is_empty(),
            "the fetch failure disappeared instead of being redacted: {market}"
        );
        assert!(
            !last_error.contains("SECRETKEY123"),
            "key leaked: {last_error}"
        );
        assert!(
            !last_error.contains("127.0.0.1"),
            "endpoint host leaked: {last_error}"
        );
        assert!(
            !last_error.contains("://"),
            "a URL reached the agent: {last_error}"
        );
    }

    async fn wait_until_finished(svc: &Service, key: &(String, String)) {
        for _ in 0..400 {
            if svc
                .inner
                .feed_pollers
                .lock()
                .unwrap()
                .get(key)
                .is_some_and(|h| h.is_finished())
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("the test task never finished");
    }

    async fn acting_with_usd_yield(dir: &std::path::Path) -> Service {
        let svc = packages_service(dir).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        svc.record_role(crate::single_instance::Role::Acting {
            lock_path: dir.join("kit.lock"),
        });
        svc
    }

    /// A dead poller is reported dead and restarted once at once; a second death inside the package's own feed_s waits (no restart loop).
    #[tokio::test]
    async fn a_dead_poller_is_respawned_once_then_held_to_the_feed_cadence() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let key = ("demo".to_string(), "dialectic/usd-yield".to_string());
        let kill = |svc: &Service| {
            let dead = tokio::spawn(async { panic!("feed cache lock poisoned") });
            if let Some(old) = svc
                .inner
                .feed_pollers
                .lock()
                .unwrap()
                .insert(key.clone(), dead)
            {
                old.abort();
            }
        };
        kill(&svc);
        wait_until_finished(&svc, &key).await;
        assert_eq!(
            svc.poller_state(&key.0, &key.1),
            "dead",
            "a finished task is not polling"
        );
        assert!(
            svc.supervise_feed_pollers().is_empty(),
            "the first death restarts at once"
        );
        assert_eq!(svc.poller_state(&key.0, &key.1), "running");
        kill(&svc);
        wait_until_finished(&svc, &key).await;
        assert_eq!(svc.supervise_feed_pollers(), vec![key.clone()]);
        assert_eq!(svc.poller_state(&key.0, &key.1), "dead");
    }

    /// When a dead poller cannot be respawned, its entry stays (dead), so health reports it and the next call retries.
    #[tokio::test]
    async fn a_poller_that_cannot_respawn_stays_dead_not_missing() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let key = ("demo".to_string(), "dialectic/usd-yield".to_string());
        let dead = tokio::spawn(async { panic!("poller died") });
        if let Some(old) = svc
            .inner
            .feed_pollers
            .lock()
            .unwrap()
            .insert(key.clone(), dead)
        {
            old.abort();
        }
        wait_until_finished(&svc, &key).await;
        // The machine now sits on a chain the package serves no feed on, so
        // a respawn has nothing to start.
        svc.inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .chain = "base".into();
        assert_eq!(svc.supervise_feed_pollers(), vec![key.clone()]);
        assert_eq!(svc.poller_state(&key.0, &key.1), "dead");
    }

    /// A package (re)install clears that feed's inline-refetch back-off, so the next write refetches.
    #[tokio::test]
    async fn an_install_clears_the_inline_refetch_back_off() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let key = ("demo".to_string(), "dialectic/usd-yield".to_string());
        let other = ("demo".to_string(), "other/pkg".to_string());
        {
            let mut a = svc.inner.feed_inline_attempts.lock().unwrap();
            a.insert(key.clone(), 1);
            a.insert(other.clone(), 1);
        }
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        let a = svc.inner.feed_inline_attempts.lock().unwrap();
        assert!(
            !a.contains_key(&key),
            "the reinstalled feed refetches at once"
        );
        assert!(a.contains_key(&other), "other feeds keep their back-off");
    }

    /// A payment that newly reads as collected or active clears the back-off of that curator's feeds on that Safe; one already active clears nothing.
    #[tokio::test]
    async fn a_settled_payment_clears_that_curator_s_back_off() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let key = ("demo".to_string(), "dialectic/usd-yield".to_string());
        let seed = |svc: &Service| {
            svc.inner
                .feed_inline_attempts
                .lock()
                .unwrap()
                .insert(key.clone(), 1);
        };
        let held = |svc: &Service| {
            svc.inner
                .feed_inline_attempts
                .lock()
                .unwrap()
                .contains_key(&key)
        };
        seed(&svc);
        svc.note_payment_transition("demo", "active", "active", "dialectic");
        assert!(held(&svc), "no transition, no reset");
        svc.note_payment_transition("demo", "sending", "pending", "dialectic");
        assert!(held(&svc), "not collected yet");
        svc.note_payment_transition("demo", "sending", "awaiting_index", "someone-else");
        assert!(held(&svc), "another curator's payment");
        svc.note_payment_transition("demo", "sending", "awaiting_index", "dialectic");
        assert!(!held(&svc), "collected: refetch at once");
        seed(&svc);
        svc.note_payment_transition("demo", "awaiting_index", "active", "dialectic");
        assert!(!held(&svc), "indexed: refetch at once");
    }

    /// An Observing process never starts or respawns a poller, and never reports one as its own.
    #[tokio::test]
    async fn observing_process_never_respawns_a_poller() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        svc.record_role(crate::single_instance::Role::Observing {
            holder_pid: 1,
            reason: String::new(),
        });
        assert!(svc.supervise_feed_pollers().is_empty());
        assert!(svc.inner.feed_pollers.lock().unwrap().is_empty());
        assert_eq!(
            svc.poller_state("demo", "dialectic/usd-yield"),
            "not_this_process"
        );
    }

    /// Install racing an Acting start leaves one live poller; the one it replaced is stopped, not orphaned.
    #[tokio::test]
    async fn install_and_acting_start_leave_one_live_poller() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let key = ("demo".to_string(), "dialectic/usd-yield".to_string());
        let before = svc
            .inner
            .feed_pollers
            .lock()
            .unwrap()
            .get(&key)
            .map(|h| h.abort_handle())
            .expect("acting started one");
        let (installed, ()) = tokio::join!(
            svc.install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/usd-yield".into(),
                api_key: Some("k-1".into()),
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            })),
            async { svc.start_feed_pollers() }
        );
        installed.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            before.is_finished(),
            "the replaced poller was stopped, not orphaned"
        );
        assert!(
            svc.inner
                .feed_pollers
                .lock()
                .unwrap()
                .get(&key)
                .is_some_and(|h| !h.is_finished()),
            "one live poller remains"
        );
    }

    /// health_check's short default against `detail: true` on one setup: every top-level field of
    /// the full answer is in the short one, in the same order (version and build first); the full
    /// answer has no `left_out`; the short one is never longer.
    #[tokio::test]
    async fn health_check_short_by_default_and_whole_with_detail() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let text = |r: &CallToolResult| r.content[0].as_text().unwrap().text.clone();
        let full = text(
            &svc.health_check(Parameters(crate::tools::HealthCheckArgs {
                detail: Some(true),
            }))
            .await
            .unwrap(),
        );
        let short = text(
            &svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
                .await
                .unwrap(),
        );
        let keys = |t: &str| -> Vec<String> {
            serde_json::from_str::<crate::tools::health_short::Ordered>(t)
                .unwrap()
                .0
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        };
        let (fk, sk) = (keys(&full), keys(&short));
        assert_eq!(&fk[..2], ["version", "build"]);
        assert!(!fk.contains(&"left_out".to_string()));
        let sk_fields: Vec<String> = sk.into_iter().filter(|k| k != "left_out").collect();
        assert_eq!(fk, sk_fields);
        assert!(short.len() <= full.len());
        eprintln!(
            "health_check bytes: full {} short {}",
            full.len(),
            short.len()
        );
    }

    /// health_check carries a feeds block that names no endpoint.
    #[tokio::test]
    async fn health_check_reports_each_feed_without_an_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let svc = acting_with_usd_yield(dir.path()).await;
        let v = text_of(
            &svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
                .await
                .unwrap(),
        );
        let feeds = v["feeds"].as_array().expect("feeds block");
        let row = feeds
            .iter()
            .find(|r| r["package_id"] == "dialectic/usd-yield")
            .expect("the installed feed");
        assert_eq!(row["poller"], "running");
        assert!(!v["feeds"].to_string().contains("127.0.0.1"));
    }

    /// `Service::new` spawns no standing pollers: construction leaves the map empty and Acting starts them.
    #[tokio::test]
    async fn standing_feed_pollers_start_only_after_acting_role() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        assert!(
            svc.inner.feed_pollers.lock().unwrap().is_empty(),
            "install without a role must not open standing curator sockets"
        );

        drop(svc);
        let again = packages_service(dir.path()).await;
        assert!(
            again.inner.feed_pollers.lock().unwrap().is_empty(),
            "Service::new must not spawn pollers before record_role, even when packages \
             already exist on disk"
        );
        again.record_role(crate::single_instance::Role::Acting {
            lock_path: dir.path().join("kit.lock"),
        });
        assert!(
            !again.inner.feed_pollers.lock().unwrap().is_empty(),
            "Acting must start standing pollers for installed feed-bearing packages"
        );
        again.record_role(crate::single_instance::Role::Observing {
            holder_pid: 1,
            reason: String::new(),
        });
        assert!(
            again.inner.feed_pollers.lock().unwrap().is_empty(),
            "Observing must abort standing pollers"
        );
    }

    #[tokio::test]
    async fn feedless_paid_install_and_update_use_only_exact_bound_issuer() {
        use axum::{Json, Router, http::StatusCode, routing::get};
        use serde_json::json;
        let safe: alloy::primitives::Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        let other = alloy::primitives::Address::repeat_byte(2);
        for case in [
            "valid",
            "revoked_update",
            "missing",
            "wrong_safe",
            "wrong_curator",
            "legacy",
            "issuer_wrong_safe",
            "basic",
            "unanswered",
            "redirect",
            "userinfo_origin",
            "query_origin",
            "fragment_origin",
        ] {
            let rank = if case == "basic" { 1 } else { 2 };
            let tier = if rank == 1 { "basic" } else { "pro" };
            let picture = json!({"safe":if case == "issuer_wrong_safe" {other} else {safe},
                "effective_tier":{"id":tier,"rank":rank,"paid_rank":rank,"granted_rank":0},
                "layers":[{"tier":tier,"rank":rank,"state":"current","entitled":true}]});
            let status = if case == "redirect" {
                StatusCode::TEMPORARY_REDIRECT
            } else if case == "unanswered" {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            };
            let revoked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let issuer_revoked = revoked.clone();
            let redirects = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let redirect_hits = redirects.clone();
            let redirected_picture = picture.clone();
            let app = Router::new()
                .route(
                    "/v1/billing_status",
                    get(move |headers: axum::http::HeaderMap| {
                        let picture = picture.clone();
                        let revoked = issuer_revoked.load(std::sync::atomic::Ordering::SeqCst);
                        async move {
                            assert_eq!(headers.get("authorization").unwrap(), "Bearer fixture-key");
                            (
                                if revoked {
                                    StatusCode::FORBIDDEN
                                } else {
                                    status
                                },
                                [("location", "/redirected-grant")],
                                Json(picture),
                            )
                        }
                    }),
                )
                .route(
                    "/redirected-grant",
                    get(move || {
                        redirect_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let picture = redirected_picture.clone();
                        async move { Json(picture) }
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let dir = tempfile::tempdir().unwrap();
            let seeded = packages_service_with_feed(dir.path(), &endpoint).await;
            let validated = match case {
                "userinfo_origin" => endpoint.replacen("http://", "http://user@", 1),
                "query_origin" => format!("{endpoint}?issuer=other"),
                "fragment_origin" => format!("{endpoint}#other"),
                _ => format!("{endpoint}/v1/catalog"),
            };
            if case != "missing" {
                seeded
                    .inner
                    .credentials
                    .store(
                        if case == "wrong_curator" {
                            "someone-else"
                        } else {
                            "dialectic"
                        },
                        "fixture-key",
                        &validated,
                        1,
                        if case == "legacy" {
                            None
                        } else {
                            Some(if case == "wrong_safe" { other } else { safe })
                        },
                    )
                    .unwrap();
            }
            let cat_path = dir.path().join("catalog.json");
            let mut catalog: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&cat_path).unwrap()).unwrap();
            // Both first install and version update lack any feed-bearing package.
            for version in ["9.0.0", "9.0.1"] {
                let revoked_update = case == "revoked_update" && version == "9.0.1";
                revoked.store(revoked_update, std::sync::atomic::Ordering::SeqCst);
                let expected = case == "valid" || (case == "revoked_update" && !revoked_update);
                let manifest = &mut catalog["packages"][0];
                manifest["package_id"] = json!("dialectic/feedless-paid");
                manifest["version"] = json!(version);
                manifest["access"] = json!({"min_tier":"pro"});
                for chain in manifest["chains"].as_object_mut().unwrap().values_mut() {
                    chain["feed"] = serde_json::Value::Null;
                }
                sign_manifest(manifest, VECTORS_KEY);
                std::fs::write(&cat_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
                let svc = Service::new(seeded.settings()).await.unwrap();
                let result = svc
                    .install_package(Parameters(InstallPackageArgs {
                        machine: Some("demo".into()),
                        package_id: "dialectic/feedless-paid".into(),
                        api_key: None,
                        accept_issues: Some(true),
                        deep_audit: None,
                        allow_older_version: None,
                    }))
                    .await;
                assert_eq!(result.is_ok(), expected, "{case}/{version}: {result:?}");
                let installed = svc.inner.packages.list("demo").unwrap();
                assert_eq!(redirects.load(std::sync::atomic::Ordering::SeqCst), 0);
                let package = installed
                    .iter()
                    .find(|p| p.package_id == "dialectic/feedless-paid");
                if expected {
                    assert_eq!(package.unwrap().version, version);
                } else {
                    if revoked_update {
                        assert_eq!(package.unwrap().version, "9.0.0");
                    } else {
                        assert!(package.is_none());
                    }
                    let message = result.unwrap_err().message.to_string();
                    if case == "legacy" {
                        // A key without a Safe binding is refused before any
                        // issuer question: register a scoped key instead.
                        assert!(message.contains("no Safe binding"), "{message}");
                    } else {
                        assert!(message.contains("issuer-granted access"), "{message}");
                    }
                }
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn arbitrary_paid_package_install_requires_explicit_safe_and_tier_entitlement() {
        for (state, tier, bound_safe, expected) in [
            (
                "current",
                "pro",
                "0x0000000000000000000000000000000000000001",
                true,
            ),
            (
                "grace",
                "pro",
                "0x0000000000000000000000000000000000000001",
                true,
            ),
            (
                "lapsed",
                "pro",
                "0x0000000000000000000000000000000000000001",
                false,
            ),
            (
                "current",
                "basic",
                "0x0000000000000000000000000000000000000001",
                false,
            ),
            (
                "current",
                "pro",
                "0x00000000000000000000000000000000000000B2",
                false,
            ),
            ("current", "pro", "", false),
        ] {
            let picture =
                serde_json::json!({"safe":bound_safe,"layers":[{"tier":tier,"state":state}]});
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let feed = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        return;
                    };
                    let mut buffer = [0u8; 4096];
                    let _ = stream.read(&mut buffer).await;
                    let body = picture.to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let seeded = packages_service_with_feed(dir.path(), &feed).await;
            let cat_path = dir.path().join("catalog.json");
            let mut catalog: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&cat_path).unwrap()).unwrap();
            let manifest = &mut catalog["packages"][0];
            // Deliberately outside the hard-coded paid package IDs.
            manifest["package_id"] = serde_json::json!("dialectic/new-paid-venue");
            manifest["access"] = serde_json::json!({"min_tier":"pro"});
            sign_manifest(manifest, VECTORS_KEY);
            std::fs::write(&cat_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
            let svc = Service::new(seeded.settings()).await.unwrap();
            let result = svc
                .install_package(Parameters(InstallPackageArgs {
                    machine: Some("demo".into()),
                    package_id: "dialectic/new-paid-venue".into(),
                    api_key: Some("fixture-key".into()),
                    accept_issues: Some(true),
                    deep_audit: None,
                    allow_older_version: None,
                }))
                .await;
            server.abort();
            assert_eq!(
                result.is_ok(),
                expected,
                "state={state},tier={tier},safe={bound_safe}: {result:?}"
            );
            let installed = svc.inner.packages.list("demo").unwrap();
            assert_eq!(
                installed
                    .iter()
                    .any(|p| p.package_id == "dialectic/new-paid-venue"),
                expected
            );
        }
    }

    #[tokio::test]
    async fn paid_install_refuses_when_billing_is_lapsed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let feed = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"layers":[{"tier":"basic","state":"lapsed"}]}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service_with_feed(dir.path(), &feed).await;
        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: None,
                package_id: "dialectic/usd-yield".into(),
                api_key: Some("k-1".into()),
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect_err("lapsed billing must refuse paid persist");
        task.abort();
        let msg = err.to_string();
        assert!(msg.contains("get_billing_status"), "{msg}");
        assert!(
            msg.contains("not current after collect") || msg.contains("not installed"),
            "{msg}"
        );
        assert!(svc.inner.packages.list("demo").unwrap().is_empty());
    }

    #[tokio::test]
    async fn install_wrong_chain_refused() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let err = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/base-only".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("does not cover chain"), "{err}");
        assert!(svc.inner.packages.list("demo").unwrap().is_empty());
    }

    #[tokio::test]
    async fn remove_package_unregisters() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        // With no record of what the loaded root holds, a local removal could orphan root permissions, so it is refused.
        let refused = svc
            .remove_package(Parameters(RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/usd-yield".into(),
            }))
            .await
            .unwrap_err();
        assert_eq!(refused.data.unwrap()["code"], "removal_needs_root_record");
        // The root's record holds none of its positions: removed locally.
        crate::compose::store_caliber(
            &svc.settings().state_dir(),
            "demo",
            &crate::compose::StoredCaliber {
                produced_root: format!("{:?}", svc.libraries()["demo"].root()),
                integrations_ref: "test".into(),
                doc: crate::compose::CaliberDoc {
                    chain_id: 1,
                    caliber_address: "0x1".into(),
                    positions: Vec::new(),
                    package_config: Default::default(),
                },
            },
        )
        .unwrap();
        let res = svc
            .remove_package(Parameters(RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/usd-yield".into(),
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert_eq!(v["removed"]["package_id"], "dialectic/usd-yield");
        assert!(svc.inner.packages.list("demo").unwrap().is_empty());
        // Removing again is the typed not-installed error.
        let err = svc
            .remove_package(Parameters(RemovePackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/usd-yield".into(),
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not installed"), "{err}");
    }

    // ── end-to-end against the base rootfile (real position ids) ────────

    /// base_rootfile.toml's two accounting positions.
    const POS_A: &str = "139413950872178327618780794029720272648";
    const POS_B: &str = "124950897666043067778490963210168271104";

    /// "This process has no poller" and "the feed is not responding" are different facts: a one-shot `orbit-mcp <tool>` call (`Service::new_cli`) spawns no feed pollers, so a null age is the normal CLI answer and must not read as a curator fault.
    #[tokio::test]
    async fn no_poller_and_stale_feed_are_distinguishable_in_the_payload() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();

        // Exactly the state `Service::new_cli` leaves a one-shot in: the
        // package is installed and feed-bearing, and nothing polls it here.
        svc.inner.feed_pollers.lock().unwrap().clear();

        let v = text_of(
            &svc.get_market_context(Parameters(GetMarketContextArgs {
                machine: Some("demo".into()),
                refresh: Some(false),
                detail: None,
            }))
            .await
            .unwrap(),
        );
        let block = &v["package_feeds"].as_array().expect("per-package blocks")[0];
        assert!(
            block["feed_age_seconds"].is_null(),
            "precondition: this process has no feed data: {block}"
        );
        assert_eq!(
            block["polled_by_this_process"], false,
            "a null age MUST be accompanied by whether this process even polls, or the \
             reader cannot tell 'no data arrived' from 'never asked': {block}"
        );
        let warnings = serde_json::to_string(&v["warnings"]).unwrap();
        assert!(
            warnings.contains("runs no feed poller"),
            "the warning must say this process does not poll: {warnings}"
        );
        assert!(
            !warnings.contains("has EVER been fetched"),
            "a process that never polled has not observed a stale feed — it has observed \
             nothing, and must not report a curator-shaped fault: {warnings}"
        );

        // Non-vacuity: a process that does poll this feed and still has no data is the genuine "nothing has ever arrived" case and keeps saying so.
        svc.inner.feed_pollers.lock().unwrap().insert(
            ("demo".to_string(), "dialectic/usd-yield".to_string()),
            tokio::spawn(async {}),
        );
        let v = text_of(
            &svc.get_market_context(Parameters(GetMarketContextArgs {
                machine: Some("demo".into()),
                refresh: Some(false),
                detail: None,
            }))
            .await
            .unwrap(),
        );
        let block = &v["package_feeds"].as_array().unwrap()[0];
        assert_eq!(block["polled_by_this_process"], true);
        let warnings = serde_json::to_string(&v["warnings"]).unwrap();
        assert!(
            warnings.contains("has EVER been fetched"),
            "a process that polls and has received nothing must still report it: {warnings}"
        );
    }

    /// `get_market_context` passes the curator's signed `apr_stats` through beside the live `apr` (absent when the curator sends none), and its late-feed warning says when Orbit last received the feed, never "the curator's freshness SLA".
    #[tokio::test]
    async fn market_context_passes_apr_stats_through_and_words_feed_age_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        svc.inner.feed_pollers.lock().unwrap().insert(
            ("demo".to_string(), "dialectic/usd-yield".to_string()),
            tokio::spawn(async {}),
        );
        let stats = serde_json::json!({"methodology": "curator's words", "windows": {
            "24h": {"mean_bps": 492, "p50_bps": 483, "p25_bps": 478, "p75_bps": 489,
                    "min_bps": 467, "max_bps": 822, "n_samples": 48, "as_of": "2026-11-16T17:37:31Z"}}});
        let row = |pid: &str, with_stats: bool| {
            let mut raw = serde_json::json!({
                "schema_version": "1", "position_id": pid, "chain_id": 8453u64,
                "as_of": "2026-11-16T00:00:00Z", "ttl_s": 900, "risk_status": "normal",
                "apr": {"total_bps": 808, "net_of_fees": true, "methodology": "spot"},
            });
            if with_stats {
                raw["apr_stats"] = stats.clone();
            }
            crate::feed::parse_position(&raw).unwrap().0
        };
        let mut feed = crate::feed::MachineFeed::default();
        feed.positions.insert(POS_A.into(), row(POS_A, true));
        feed.positions.insert(POS_B.into(), row(POS_B, false));
        feed.last_success_unix = Some(chrono::Utc::now().timestamp() - 2000);
        svc.inner
            .feed
            .insert_package_for_test("demo", "dialectic/usd-yield", feed);

        let v = text_of(
            &svc.get_market_context(Parameters(GetMarketContextArgs {
                machine: Some("demo".into()),
                refresh: Some(false),
                detail: None,
            }))
            .await
            .unwrap(),
        );
        let positions = v["package_feeds"][0]["positions"].as_array().unwrap();
        let find = |pid: &str| {
            positions
                .iter()
                .find(|p| p["position_id"] == pid)
                .unwrap_or_else(|| panic!("{pid} in {v}"))
                .clone()
        };
        let a = find(POS_A);
        assert_eq!(a["apr_stats"], stats, "passed through as signed: {a}");
        assert_eq!(a["apr"]["total_bps"], 808, "beside the live rate: {a}");
        assert!(find(POS_B)["apr_stats"].is_null(), "absent when not sent");
        let warnings = serde_json::to_string(&v["warnings"]).unwrap();
        assert!(
            warnings.contains("Orbit last received this feed")
                && warnings.contains("the package's declared max_age_s")
                && warnings.contains("not the curator's `as_of`"),
            "{warnings}"
        );
        assert!(!warnings.contains("freshness SLA"), "{warnings}");
    }

    /// A fresh process (a one-shot command, or one that only watches) fetches the feed once, verified like a write, instead of answering "no market data"; within the feed's interval it does not fetch again, and `refresh: true` does.
    #[tokio::test]
    async fn a_fresh_process_fetches_market_data_once_and_refresh_fetches_again() {
        use alloy::signers::{SignerSync, local::PrivateKeySigner};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mut raw = demo_manifest("dialectic/usd-yield", Some(&endpoint));
        sign_manifest(&mut raw, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(raw).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: Some("disposable-test-credential".into()),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let mut payload = serde_json::json!({
            "schema_version": "1", "position_id": POS_A, "chain_id": 8453,
            "as_of": chrono::Utc::now().to_rfc3339(), "ttl_s": 300, "risk_status": "normal",
        });
        let signer: PrivateKeySigner = VECTORS_KEY.parse().unwrap();
        let message = format!(
            "{}\n{}",
            crate::feed::DOMAIN_POSITION,
            serde_jcs::to_string(&payload).unwrap()
        );
        payload["signature"] = serde_json::json!(
            signer
                .sign_message_sync(message.as_bytes())
                .unwrap()
                .to_string()
        );
        let body = serde_json::json!({"positions": [payload]}).to_string();
        let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = served.clone();
        let responder = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut bytes = [0u8; 8192];
                let _ = socket.read(&mut bytes).await.unwrap();
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        // Exactly a one-shot's state: nothing polls here, nothing is cached.
        svc.inner.feed_pollers.lock().unwrap().clear();
        let ask = |refresh: Option<bool>| {
            let svc = svc.clone();
            async move {
                text_of(
                    &svc.get_market_context(Parameters(GetMarketContextArgs {
                        machine: Some("demo".into()),
                        refresh,
                        detail: None,
                    }))
                    .await
                    .unwrap(),
                )
            }
        };
        let hits = || served.load(std::sync::atomic::Ordering::SeqCst);

        let v = ask(None).await;
        let block = &v["package_feeds"].as_array().unwrap()[0];
        assert_eq!(hits(), 1, "fetched once: {v}");
        assert_eq!(block["fetched_by_this_call"], true, "{block}");
        assert!(block["feed_age_seconds"].as_i64().is_some(), "{block}");
        let warnings = serde_json::to_string(&v["warnings"]).unwrap();
        assert!(!warnings.contains("NO market data"), "{warnings}");
        assert!(!warnings.contains("has EVER been fetched"), "{warnings}");
        let cached = svc.inner.feed.get("demo", "dialectic/usd-yield").unwrap();
        assert!(
            cached.positions.contains_key(POS_A),
            "the verified row is held"
        );

        // Data held and within the feed's interval: no second fetch.
        let v = ask(None).await;
        assert_eq!(hits(), 1, "no refetch within the feed's interval");
        assert_eq!(v["package_feeds"][0]["fetched_by_this_call"], false);

        // refresh: true asks the feed now.
        let v = ask(Some(true)).await;
        assert_eq!(hits(), 2);
        assert_eq!(v["package_feeds"][0]["fetched_by_this_call"], true);

        // refresh: false never asks.
        let v = ask(Some(false)).await;
        assert_eq!(hits(), 2);
        assert_eq!(v["package_feeds"][0]["fetched_by_this_call"], false);
        responder.abort();
    }

    /// `get_market_context` never hands the agent a feed endpoint (key included) in its "last fetch error" warning.
    #[tokio::test]
    async fn get_market_context_names_no_endpoint_in_a_feed_s_last_error() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();

        // A prior poll failure whose error embeds the feed endpoint's request URL, fake key included.
        svc.inner.feed.insert_package_for_test(
            "demo",
            "dialectic/usd-yield",
            crate::feed::MachineFeed {
                last_error: Some(
                    "provider error: https://feed.example.invalid/v2/SECRETKEY123 timed out".into(),
                ),
                ..Default::default()
            },
        );

        let v = text_of(
            &svc.get_market_context(Parameters(GetMarketContextArgs {
                machine: Some("demo".into()),
                refresh: Some(false),
                detail: None,
            }))
            .await
            .unwrap(),
        );
        let warnings = serde_json::to_string(&v["warnings"]).unwrap();
        assert!(
            warnings.contains("last fetch error"),
            "the warning disappeared instead of being redacted: {v}"
        );
        assert!(!warnings.contains("SECRETKEY123"), "key leaked: {warnings}");
        assert!(
            !warnings.contains("feed.example.invalid"),
            "host leaked: {warnings}"
        );
        assert!(
            !warnings.contains("://"),
            "a URL reached the agent: {warnings}"
        );
    }

    /// A setup the wizard finished on Base, whose default plan is owner export, reaches `completion` through the real status builder: the owner-export branch never overwrites a finished rail.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_finished_owner_export_setup_reaches_completion() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Wizard)
            .unwrap();
        let mut facts = crate::onboard::linear::LinearFacts::blank_chat();
        facts.surface = Some(crate::onboard::surface::Surface::Wizard);
        for done in [
            &mut facts.operator_keystore,
            &mut facts.rpc_profile,
            &mut facts.collect_inputs,
            &mut facts.module_deployed,
            &mut facts.ownership_transferred,
            &mut facts.corridor_packages_installed,
            &mut facts.corridor_composed,
            &mut facts.batch_proposed,
            &mut facts.batch_executed,
            &mut facts.guardian_funded,
            &mut facts.watchdog_prepared,
        ] {
            *done = true;
        }
        facts.proposer = crate::onboard::linear::ProposerReadiness::OwnerExport;
        facts.safe = Some(
            "0x5aFE00000000000000000000000000000000A001"
                .parse()
                .unwrap(),
        );
        assert!(crate::onboard::linear::completion_due(
            crate::onboard::linear::chat_next(&facts).step
        ));
        super::onboard_tools::LINEAR_FACTS_OVERRIDE.with(|o| *o.borrow_mut() = Some(facts));
        let st: serde_json::Value = serde_json::from_str(
            &svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("base".into()),
            }))
            .await
            .unwrap()
            .content[0]
                .as_text()
                .unwrap()
                .text,
        )
        .unwrap();
        super::onboard_tools::LINEAR_FACTS_OVERRIDE.with(|o| *o.borrow_mut() = None);
        assert!(st.get("completion").is_some_and(|c| c.is_object()), "{st}");
        for overwritten in [
            "selected_package_setup_complete",
            "prepare_selected_packages",
            "owner_batch",
        ] {
            assert_ne!(st["current"], overwritten, "{st}");
        }
        assert!(
            !st["next"]
                .as_str()
                .unwrap_or_default()
                .contains("Selected-package setup"),
            "{st}"
        );
    }

    /// In chat, a Safe just set up and still empty (`aha_deposit`) gets `completion` too, through the real status builder on the Base owner-export fixture; another Safe's rail gets none.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_chat_setup_with_an_empty_safe_reaches_completion() {
        for (rail_safe, expect_completion) in [
            ("0x5aFE00000000000000000000000000000000A001", true),
            ("0x5555555555555555555555555555555555555555", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let svc = base_packages_service(dir.path()).await;
            crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Chat)
                .unwrap();
            let mut facts = crate::onboard::linear::LinearFacts::blank_chat();
            for done in [
                &mut facts.operator_keystore,
                &mut facts.rpc_profile,
                &mut facts.collect_inputs,
                &mut facts.module_deployed,
                &mut facts.ownership_transferred,
                &mut facts.corridor_packages_installed,
                &mut facts.corridor_composed,
                &mut facts.batch_proposed,
                &mut facts.batch_executed,
                &mut facts.guardian_funded,
                &mut facts.watchdog_prepared,
            ] {
                *done = true;
            }
            facts.proposer = crate::onboard::linear::ProposerReadiness::OwnerExport;
            facts.safe = Some(rail_safe.parse().unwrap());
            assert_eq!(
                crate::onboard::linear::chat_next(&facts).step,
                crate::onboard::linear::RailStep::AhaDeposit
            );
            super::onboard_tools::LINEAR_FACTS_OVERRIDE.with(|o| *o.borrow_mut() = Some(facts));
            let st: serde_json::Value = serde_json::from_str(
                &svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: None,
                    chain: Some("base".into()),
                }))
                .await
                .unwrap()
                .content[0]
                    .as_text()
                    .unwrap()
                    .text,
            )
            .unwrap();
            super::onboard_tools::LINEAR_FACTS_OVERRIDE.with(|o| *o.borrow_mut() = None);
            assert_eq!(
                st.get("completion").is_some(),
                expect_completion,
                "{rail_safe}: {st}"
            );
            if !expect_completion {
                assert!(
                    !st["summary"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("Setup is done"),
                    "no claim without the check: {st}"
                );
            }
        }
    }

    /// A finished rail about a Safe the status is not about (or with no Safe selected) never leaves a half-set status: the wizard hand-over stays.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_finished_rail_about_another_safe_keeps_the_wizard_hand_over() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Wizard)
            .unwrap();
        let mut facts = crate::onboard::linear::LinearFacts::blank_chat();
        facts.surface = Some(crate::onboard::surface::Surface::Wizard);
        for done in [
            &mut facts.operator_keystore,
            &mut facts.rpc_profile,
            &mut facts.collect_inputs,
            &mut facts.module_deployed,
            &mut facts.ownership_transferred,
            &mut facts.corridor_packages_installed,
            &mut facts.corridor_composed,
            &mut facts.batch_proposed,
            &mut facts.batch_executed,
            &mut facts.guardian_funded,
            &mut facts.watchdog_prepared,
        ] {
            *done = true;
        }
        facts.proposer = crate::onboard::linear::ProposerReadiness::OwnerExport;
        // Another Safe's rail.
        facts.safe = Some(alloy::primitives::Address::repeat_byte(0x55));
        super::onboard_tools::LINEAR_FACTS_OVERRIDE.with(|o| *o.borrow_mut() = Some(facts));
        let st: serde_json::Value = serde_json::from_str(
            &svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("base".into()),
            }))
            .await
            .unwrap()
            .content[0]
                .as_text()
                .unwrap()
                .text,
        )
        .unwrap();
        super::onboard_tools::LINEAR_FACTS_OVERRIDE.with(|o| *o.borrow_mut() = None);
        assert!(st.get("completion").is_none(), "{st}");
        assert_ne!(st["current"], "free_complete", "{st}");
    }

    /// A service whose machine runs base_rootfile.toml (chain base) with a
    /// catalog whose usd-yield package GOVERNS the rootfile's positions.
    /// A refused key request is a stop that every later read repeats: the quote, the
    /// status and the setup step say the same sentence and "wait", never "ask again",
    /// and no later read makes a new request by itself.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_refused_key_request_is_a_stop_every_later_read_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        let (name, cfg) = svc
            .settings()
            .machines
            .iter()
            .map(|(n, c)| (n.clone(), c.clone()))
            .next()
            .unwrap();
        let identity = || crate::watchdog_settings::Identity {
            safe: name.clone(),
            expected_safe: cfg.safe,
            expected_chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap(),
        };
        // Nothing refused yet: the quote says to set the key up, and names the stop.
        let quote = svc.credential_quote(identity()).await.unwrap();
        assert_eq!(quote["status"], "ready", "{quote}");
        let next = quote["next"].as_str().unwrap();
        assert!(
            next.contains("sets up the free access key by itself"),
            "{next}"
        );
        assert!(
            next.ends_with("relay its owner_words as written and wait; do not retry on your own."),
            "{next}"
        );
        // This fixture has no operator signer, so the request never leaves: not a stop, nothing
        // remembered, and the quote still says to set the key up.
        let unsigned = svc
            .credential_acquire(crate::tools::credential_tools::AcquireArgs {
                identity: identity(),
                revision: None,
            })
            .await
            .unwrap();
        assert_eq!(unsigned["status"], "refused", "{unsigned}");
        assert_eq!(
            unsigned["next"],
            "Relay owner_words as written. Nothing was charged."
        );
        assert!(svc.remembered_credential_stop(&name).is_none());
        assert_eq!(
            svc.credential_quote(identity()).await.unwrap()["status"],
            "ready"
        );
        // A wallet the service doesn't accept yet is not remembered either.
        let answer_for = |status: u16, slug: &str| {
            crate::tools::credential_tools::access_answer(
                &identity(),
                &crate::install_mint::Report::from_unminted(
                    &crate::curator_mint::classify(status, &serde_json::json!({"error": slug})),
                    "dialectic",
                    true,
                ),
                false,
            )
            .unwrap_err()
        };
        for (status, slug) in [
            (403, "not_safe_operator"),
            (429, "rate_limited"),
            (503, "x"),
        ] {
            svc.note_key_answer(cfg.safe, &answer_for(status, slug));
            assert!(svc.remembered_credential_stop(&name).is_none(), "{slug}");
        }
        // The service refuses the registration itself: the stop that is remembered.
        let refused = answer_for(403, "registration_refused");
        svc.note_key_answer(cfg.safe, &refused);
        // The quote now repeats that answer instead of "call acquire_credential now".
        let quote = svc.credential_quote(identity()).await.unwrap();
        assert_eq!(quote, refused);
        assert_eq!(
            quote["next"],
            "Relay owner_words as written and stop. Do not retry: trying again will not change this. Nothing was charged."
        );
        let (step, next) = svc.remembered_credential_stop(&name).unwrap();
        assert_eq!(step["status"], "refused");
        assert_eq!(step["refusal"], "final");
        assert_eq!(step["reason"], refused["owner_words"]);
        assert!(step["next"].is_null(), "{step}");
        let read_status = || async {
            let args = serde_json::from_value(serde_json::json!({"safe": name})).unwrap();
            let status = svc.get_onboarding_status(Parameters(args)).await.unwrap();
            serde_json::from_str::<serde_json::Value>(
                &status
                    .content
                    .iter()
                    .find_map(|c| c.as_text().map(|t| t.text.clone()))
                    .unwrap(),
            )
            .unwrap()
        };
        // While selected packages are still to install, the status carries the same stop.
        let status = read_status().await;
        assert!(
            status["batch_prerequisites"]["missing_packages"]
                .as_array()
                .is_some_and(|m| !m.is_empty()),
            "{status}"
        );
        assert_eq!(status["credential_step"]["status"], "refused", "{status}");
        assert_eq!(status["credential_step"]["refusal"], "final", "{status}");
        assert_eq!(status["next"], next, "{status}");
        // The line the agent relays agrees with the stop: the owner's sentence, never a
        // "Next: install your setup packages." beside a `next` that says stop.
        assert_eq!(status["summary"], refused["owner_words"], "{status}");
        assert!(
            !status["summary"].as_str().unwrap().starts_with("Next:"),
            "{status}"
        );
        // A later answer that is not a stop forgets it.
        svc.note_key_answer(cfg.safe, &answer_for(503, "x"));
        assert!(svc.remembered_credential_stop(&name).is_none());
        assert!(read_status().await.get("credential_step").is_none());
        svc.note_key_answer(cfg.safe, &refused);
        // With nothing left to install the key isn't needed, so the stop steers nothing.
        let mut plan = crate::onboard::setup_plan::default_for_chain("base").unwrap();
        plan.package_ids = vec!["dialectic/starter-kit".into()];
        crate::onboard::setup_plan::record(&svc.settings().state_dir(), "base", &plan).unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some(name.clone()),
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("a local catalog installs without a key");
        let status = read_status().await;
        assert_eq!(
            status["batch_prerequisites"]["missing_packages"],
            serde_json::json!([]),
            "{status}"
        );
        assert!(status.get("credential_step").is_none(), "{status}");
        assert_ne!(status["next"], next);
        assert!(svc.remembered_credential_stop(&name).is_some());
        // Once the key is held the stop is gone everywhere.
        svc.inner
            .credentials
            .store(
                "dialectic",
                "k-test",
                "http://127.0.0.1:1",
                1,
                Some(cfg.safe),
            )
            .unwrap();
        assert!(svc.remembered_credential_stop(&name).is_none());
        let quote = svc.credential_quote(identity()).await.unwrap();
        assert_eq!(quote["status"], "already_available", "{quote}");
    }

    async fn base_packages_service(dir: &std::path::Path) -> Service {
        base_packages_service_with(dir, |_| {}).await
    }

    /// [`base_packages_service`] with the feed-bearing manifest changed before it is signed.
    async fn base_packages_service_with(
        dir: &std::path::Path,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> Service {
        let mut usd = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:1"));
        usd["chains"]["8453"]["positions"][0]["positionId"] = serde_json::json!(POS_A);
        usd["chains"]["8453"]["positions"][1]["positionId"] = serde_json::json!(POS_B);
        edit(&mut usd);
        sign_manifest(&mut usd, VECTORS_KEY);
        let mut starter = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut starter, VECTORS_KEY);
        let catalog = serde_json::json!({ "schema_version": "1", "packages": [usd, starter] });
        let cat_path = dir.join("catalog.json");
        std::fs::write(&cat_path, serde_json::to_string(&catalog).unwrap()).unwrap();
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "http://127.0.0.1:1"

[packages]
catalog_url = "{cat}"
dir = "{pkgs}"

# The fixtures sign as curator `dialectic` with the spec-vectors (anvil #0)
# key; the SHIPPED dialectic pin (the real publishing key) would rightly
# reject them. Config outranks the compiled-in pin.
[packages.trusted_curators]
dialectic = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"

[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            cat = cat_path.display(),
            pkgs = dir.join("pkgs").display(),
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        // The Service's own state dir; otherwise the mandate resolvers fall back to the process-global `~/.orbit`.
        settings.state_dir = Some(dir.to_path_buf());
        // The owner token file defaults to `<real state dir>/owner-token` at deserialize time (a serde default), so it is declared here like the db and audit paths.
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        super::assert_hermetic(&settings, dir);
        Service::new(settings).await.unwrap()
    }

    fn position_payload(pid: &str, severity: &str) -> crate::feed::PositionFeed {
        serde_json::from_value(serde_json::json!({
            "schema_version": "1", "position_id": pid, "chain_id": 8453u64,
            "as_of": "2026-07-22T00:00:00Z", "ttl_s": 900, "risk_status": severity,
        }))
        .unwrap()
    }

    /// A configuration-only Safe (packages installed, none declaring a position on its chain, no rootfile) has no instruction root by design: `root_matches` is out of scope and the Safe can read ready.
    #[tokio::test]
    async fn verify_setup_keeps_the_probes_out_of_scope_root_for_a_configuration_only_safe() {
        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("starter-kit installs");
        let installed = svc.inner.packages.list("demo").unwrap();
        assert!(
            crate::packages::configuration_only(&installed, 1),
            "fixture must be configuration-only"
        );
        let v = text_of(
            &svc.verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap(),
        );
        let root = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["requirement"] == "root_matches")
            .unwrap_or_else(|| panic!("root_matches reported: {v}"))
            .clone();
        assert!(
            root["out_of_scope"]
                .as_str()
                .is_some_and(|r| r.contains("unrooted by configuration")),
            "the probe's out-of-scope verdict must survive: {root}"
        );
    }

    /// A rooted Safe (rootfile configured) whose on-chain root differs keeps `root_matches` scored (no out-of-scope reason) and does not read ready, even with only configuration packages installed.
    #[tokio::test]
    async fn verify_setup_scores_a_mismatched_root_on_a_rooted_safe() {
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) =
            live_root_rpc("0x3d8a82f7add3827c5f05f038804020d1bedcc6e322ad0ee34a2bc34259eaf3e7")
                .await;
        let seeded = packages_service(dir.path()).await;
        seeded
            .install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/starter-kit".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect("starter-kit installs");
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        let svc = Service::new(settings).await.unwrap();
        let v = text_of(
            &svc.verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap(),
        );
        rpc_task.abort();
        let root = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["requirement"] == "root_matches")
            .unwrap_or_else(|| panic!("root_matches reported: {v}"))
            .clone();
        assert_eq!(
            root["status"], "missing",
            "a different root is missing: {root}"
        );
        assert!(
            root.get("out_of_scope").is_none_or(|o| o.is_null()),
            "a rooted Safe's root is never out of scope: {root}"
        );
        assert_eq!(v["ready"], false, "{v}");
    }

    /// #75: between an executed root update and finalize_root_update, the Safe runs the update's
    /// root while Orbit still has the previous rootfile loaded. verify_setup names
    /// finalize_root_update as the next step and never advises rotating back to the old root.
    #[tokio::test]
    async fn verify_setup_before_finalize_names_finalize_and_never_rotates_back() {
        const UPDATE_ROOT: &str =
            "0x3d8a82f7add3827c5f05f038804020d1bedcc6e322ad0ee34a2bc34259eaf3e7";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = live_root_rpc(UPDATE_ROOT).await;
        let seeded = packages_service(dir.path()).await;
        seeded
            .install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/starter-kit".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect("starter-kit installs");
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        let cfg = settings.machines["demo"].clone();
        // The binding a reviewed root update leaves while it waits for finalize: its root (now
        // on chain), the previous rootfile it replaces, not finalized.
        let state = settings.state_dir();
        let path = crate::onboard::zero_root_update::binding_path(&state, "demo");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            serde_json::json!({
                "machine": "demo", "chain": cfg.chain, "safe": cfg.safe, "module": cfg.module,
                "root": UPDATE_ROOT,
                "previous": {"source": "previous", "root": format!("{:?}", alloy::primitives::B256::repeat_byte(0x11)),
                    "file_hash": format!("{:?}", alloy::primitives::B256::ZERO)},
                "finalized": false,
            })
            .to_string(),
        )
        .unwrap();
        let svc = Service::new(settings).await.unwrap();
        let v = text_of(
            &svc.verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap(),
        );
        rpc_task.abort();
        let root = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["requirement"] == "root_matches")
            .unwrap_or_else(|| panic!("root_matches reported: {v}"))
            .clone();
        assert_eq!(root["status"], "missing", "{root}");
        let all = v.to_string();
        assert!(
            !all.contains("setAllowedInstrRoot"),
            "never advises rotating back: {v}"
        );
        assert!(
            root.to_string().contains("finalize_root_update"),
            "the root check names finalize: {root}"
        );
        let first = v["instructions"][0].as_str().unwrap_or_default();
        assert!(
            first.contains("finalize_root_update"),
            "finalize is the first step: {v}"
        );
        assert!(
            v["note"]
                .as_str()
                .is_some_and(|n| n.contains("Do not rotate the root back")),
            "{v}"
        );
        assert_eq!(v["ready"], false, "{v}");
    }

    /// Declared requirements join verify_setup, and a dead RPC leaves every one of them `unverified`, never `missing`, never fix-bearing. Both packages' declarations appear.
    #[tokio::test]
    async fn verify_setup_includes_declared_checks_offline() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        for id in ["dialectic/usd-yield", "dialectic/starter-kit"] {
            let res = svc
                .install_package(Parameters(InstallPackageArgs {
                    machine: Some("demo".into()),
                    package_id: id.into(),
                    api_key: Some("k-1".into()),
                    accept_issues: None,
                    deep_audit: None,
                    allow_older_version: None,
                }))
                .await
                .unwrap();
            let v = text_of(&res);
            if id == "dialectic/usd-yield" {
                // Governs both rootfile positions.
                assert_eq!(
                    v["cross_check"]["governed"].as_array().unwrap().len(),
                    2,
                    "{v}"
                );
            }
        }
        let res = svc
            .verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        let checks = v["checks"].as_array().unwrap();
        for want in [
            "declared:dialectic/usd-yield:feed_route:0",
            "declared:dialectic/starter-kit:feed_route:0",
        ] {
            let c = checks
                .iter()
                .find(|c| c["requirement"] == want)
                .unwrap_or_else(|| panic!("missing declared check {want}: {v}"));
            assert_eq!(
                c["status"], "unverified",
                "dead RPC must be unverified: {c}"
            );
            assert!(c["fix"].is_null(), "no fix from a flake: {c}");
        }

        // This fixture declares no guardian, and one gap must not read as three: `guardian_authorized` is the finding, and the watchdog and gas floor stand down.
        for quiet in ["guardian_funded", "watchdog_live", "guardian_authorized"] {
            assert!(
                !checks.iter().any(|c| c["requirement"] == quiet),
                "no guardian is resolvable here, so `{quiet}` must not appear: {v}"
            );
        }

        assert_eq!(v["ready"], false);
    }

    /// The gas floor is wired into the report: with a dead RPC an unreadable balance surfaces as `unverified`, not as an unfunded guardian.
    #[tokio::test]
    async fn the_gas_floor_reaches_the_report_when_a_guardian_exists() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        // The fixture deliberately has no guardian; give it one so this test measures the wiring rather than the stand-down.
        svc.inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .guardian_address = Some(
            "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
        );

        let res = svc
            .verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        let checks = v["checks"].as_array().unwrap();

        let gas = checks
            .iter()
            .find(|c| c["requirement"] == "guardian_funded")
            .unwrap_or_else(|| panic!("the guardian_funded check must reach the report: {v}"));
        assert_eq!(
            gas["status"], "unverified",
            "the RPC is dead, so the balance could not be READ — and an unreadable balance is \
             never an unfunded guardian: {gas}"
        );
        assert!(
            gas["fix"].is_null(),
            "nothing to fix until we can look: {gas}"
        );
        assert!(
            gas["detail"]
                .as_str()
                .unwrap()
                .contains("could not be read"),
            "it has to say WHY it is unverified, or a reader takes it for a flake: {gas}"
        );

        // Non-vacuity: the same guardian also produces the watchdog check; both checks that key on a resolvable guardian appear.
        assert!(
            checks.iter().any(|c| c["requirement"] == "watchdog_live"),
            "a resolvable guardian produces the watchdog check too: {v}"
        );
    }

    #[tokio::test]
    async fn onboarding_gas_checks_resolve_the_keystore_guardian() {
        let dir = tempfile::tempdir().unwrap();
        let seeded = base_packages_service(dir.path()).await;
        let mut settings = seeded.settings();
        settings.machines.get_mut("demo").unwrap().guardian_address = Some(Address::ZERO);
        let svc = Service::new(settings).await.unwrap();
        let path = crate::settings::guardian_keystore_path(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Public metadata only: no signer is required to identify this guardian.
        std::fs::write(
            path,
            r#"{"address":"28c6c06298d514db089934071355e5743bf21d60"}"#,
        )
        .unwrap();
        let facts = svc.onboarding_facts("demo").await;
        assert!(matches!(
            &facts.guardian_registered,
            crate::truth::Tri::Unknown(reason) if reason.contains("isGuardian(")
        ));
        assert!(matches!(
            facts.guardian_gas.as_tri(),
            crate::truth::Tri::Unknown(reason) if reason.contains("guardian balance on base")
        ));
        // The dead RPC remains unknown, never proof that the key is funded.
        assert!(!facts.guardian_gas.is_true());
        let gas = svc
            .get_gas_top_up(Parameters(super::super::feature_scope::FeatureStatusArgs {
                chain: "base".into(),
                safe: Some("demo".into()),
            }))
            .await
            .unwrap();
        let gas = text_of(&gas);
        assert_eq!(
            gas["guardian_address"]
                .as_str()
                .unwrap()
                .parse::<Address>()
                .unwrap(),
            "0x28c6c06298d514db089934071355e5743bf21d60"
                .parse::<Address>()
                .unwrap()
        );
        assert_eq!(gas["guardian_identity"]["source"], "keystore");
        assert_eq!(gas["guardian_identity"]["state"], "authority_unverified");
        assert!(gas["guardian_identity"]["onchain_authorized"].is_null());
    }

    /// `setup_ready` is carried from verify_setup, not approximated from the on-chain root comparison: with a dead RPC the root comparison is unknown while a completed `verify_setup` reports a definite `ready: false`.
    #[tokio::test]
    async fn readiness_is_carried_from_the_report_and_is_not_the_root_comparison() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;

        // Before verify_setup has ever run there is no verdict to carry; "has not run" is a true answer.
        let before = svc.carried_setup_verdict("demo");
        let crate::truth::Tri::Unknown(why) = before.as_tri() else {
            panic!("nothing has produced a verdict yet: {before:?}");
        };
        assert!(
            why.contains("verify_setup"),
            "it must name what would establish it: {why}"
        );

        svc.verify_setup(Parameters(VerifySetupArgs {
            machine: Some("demo".into()),
        }))
        .await
        .unwrap();

        // Discriminator: the root comparison is unknown on this fixture (dead RPC), so a known carried value cannot have come from it.
        let root = svc.onboarding_facts("demo").await.root_active_onchain;
        assert!(
            matches!(root.as_tri(), crate::truth::Tri::Unknown(_)),
            "precondition: the root comparison must be unknown here, or this test cannot tell \
             the two sources apart: {root:?}"
        );
        assert_eq!(
            svc.carried_setup_verdict("demo").as_tri(),
            &crate::truth::Tri::Known(false),
            "verify_setup completed with ready:false, and THAT is what the onboarding surface \
             must carry — not the root comparison, and not a proxy for it"
        );
    }

    /// `onboarding_status_for` uses the carrier: `readiness_note` is the observable, since a status still wired to the unknown root comparison would carry that sentence instead.
    #[tokio::test]
    async fn the_onboarding_status_reports_that_readiness_was_never_established() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;

        let st = svc.onboarding_status_for("demo").await;
        let note = st
            .readiness_note
            .as_deref()
            .expect("no verdict exists, so the status must say readiness is not established");
        // The note an agent may repeat is in owner words; the carrier's own sentence (which names verify_setup) is the detail.
        let detail = st
            .readiness_detail
            .as_deref()
            .expect("the carrier's reason");
        assert!(
            detail.contains("verify_setup has not run"),
            "the detail must come from the CARRIER, not from the root comparison's RPC error: \
             {detail}"
        );
        for technical in ["verify_setup", "RPC", "_"] {
            assert!(!note.contains(technical), "{technical}: {note}");
        }
        assert!(
            !st.ready,
            "readiness is not established, so it is not ready"
        );

        // Once a real verdict exists the note goes away: a definite `false` from the report is established.
        svc.verify_setup(Parameters(VerifySetupArgs {
            machine: Some("demo".into()),
        }))
        .await
        .unwrap();
        assert!(
            svc.onboarding_status_for("demo")
                .await
                .readiness_note
                .is_none(),
            "a carried verdict is established, whichever way it went"
        );
    }

    /// A run that ends permanently `ready:false` on something only Makina can do says so (`StageState::Blocked`, `disposition: "blocked_on_third_party"`); asserts the status surface carries `third_party_blockers`.
    #[tokio::test]
    async fn a_makina_blocker_reaches_the_onboarding_status_as_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;

        // Before: nothing is blocked, because nothing has produced a verdict; `incomplete` and `blocked_on_third_party` are different answers.
        let before = svc.onboarding_status_for("demo").await;
        assert_eq!(before.disposition, "incomplete", "{before:?}");

        // A verdict carrying exactly what verify_setup produces for a Safe
        // with no MakinaX module.
        svc.inner.setup_verdicts.lock().unwrap().insert(
            "demo".to_string(),
            crate::setup::Verdict {
                ready: false,
                at_unix: chrono::Utc::now().timestamp(),
                unsatisfied: vec!["module_exists".into()],
                third_party: vec![(
                    "identity_ok: module_exists — this Safe has no module yet".into(),
                    "makina".into(),
                    Some("ask Makina governance".into()),
                )],
            },
        );

        let st = svc.onboarding_status_for("demo").await;
        assert_eq!(
            st.disposition, "blocked_on_third_party",
            "the run is not merely incomplete — it is waiting on someone else: {st:?}"
        );
        let blocked = st
            .stages
            .iter()
            .find(|s| s.state == crate::onboarding::StageState::Blocked)
            .expect("the blocked stage must be reported");
        assert_eq!(blocked.actor, "makina", "{blocked:?}");
        assert!(
            blocked.contact.is_some(),
            "a third-party stage MUST carry a way to ask: {blocked:?}"
        );
        assert!(!st.ready);
    }

    /// The operator's gas floor is wired into `verify_setup`, the surface that decides `ready`: a key that pays for every action is part of being ready.
    #[tokio::test]
    async fn the_gas_floor_reaches_the_report_for_the_operator_too() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        svc.inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .operator_address = Some(
            "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
        );

        let res = svc
            .verify_setup(Parameters(VerifySetupArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        let checks = v["checks"].as_array().unwrap();

        let gas = checks
            .iter()
            .find(|c| c["requirement"] == "operator_funded")
            .unwrap_or_else(|| panic!("the operator_funded check must reach the report: {v}"));
        assert_eq!(
            gas["status"], "unverified",
            "the RPC is dead, so the balance could not be READ — and an unreadable balance is \
             never an unfunded operator: {gas}"
        );
        assert!(
            gas["fix"].is_null(),
            "nothing to fix until we can look: {gas}"
        );

        // Non-vacuity: the same operator address also produces the authorization check.
        assert!(
            checks.iter().any(|c| c["requirement"]
                .as_str()
                .is_some_and(|r| r.starts_with("operator_authorized"))),
            "a resolvable operator produces its authorization check too: {v}"
        );
    }

    /// Per-package market-context blocks, scoped coverage duties (absent position ⇒ caution + warning), content-only packages named and exempt.
    #[tokio::test]
    async fn market_context_groups_by_package() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service(dir.path()).await;
        for id in ["dialectic/usd-yield", "dialectic/starter-kit"] {
            svc.install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: id.into(),
                api_key: Some("k-1".into()),
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap();
        }
        // Seed the package feed: POS_A served (normal), POS_B omitted.
        let now = chrono::Utc::now().timestamp();
        let mut feed = crate::feed::MachineFeed::default();
        feed.positions
            .insert(POS_A.into(), position_payload(POS_A, "normal"));
        feed.severities
            .insert(POS_A.into(), crate::feed::Severity::Normal);
        feed.risk_scores.insert(POS_A.into(), 42.0);
        feed.last_success_unix = Some(now - 10);
        svc.inner
            .feed
            .insert_package_for_test("demo", "dialectic/usd-yield", feed);

        let res = svc
            .get_market_context(Parameters(GetMarketContextArgs {
                machine: Some("demo".into()),
                refresh: None,
                detail: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert_eq!(v["configured"], true);
        let blocks = v["package_feeds"].as_array().expect("per-package blocks");
        assert_eq!(blocks.len(), 1, "one feed-bearing package: {v}");
        let b = &blocks[0];
        assert_eq!(b["package_id"], "dialectic/usd-yield");
        assert!(b["feed_age_seconds"].as_u64().unwrap() < 60);
        let positions = b["positions"].as_array().unwrap();
        assert_eq!(
            positions.len(),
            2,
            "coverage duty = its governed rootfile ids"
        );
        let pa = positions
            .iter()
            .find(|p| p["position_id"] == POS_A)
            .unwrap();
        assert_eq!(pa["risk_status"], "normal");
        assert_eq!(pa["risk_score"], 42.0, "advisory score exposed when served");
        let pb = positions
            .iter()
            .find(|p| p["position_id"] == POS_B)
            .unwrap();
        assert_eq!(
            pb["risk_status"], "caution",
            "absent from ITS feed = caution"
        );
        assert_eq!(pb["missing_from_feed"], true);
        assert_eq!(
            v["content_only_packages"],
            serde_json::json!(["dialectic/starter-kit"])
        );
        assert!(v["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str().unwrap().contains(POS_B) && w.as_str().unwrap().contains("ABSENT")
        }));
    }

    /// A position the package declares `market_data: "none"` reads as having no curator data by
    /// design: not missing from the feed, no absence warning.
    #[tokio::test]
    async fn market_context_names_a_position_without_curator_data_by_design() {
        let dir = tempfile::tempdir().unwrap();
        let svc = base_packages_service_with(dir.path(), |usd| {
            usd["chains"]["8453"]["positions"][1]["market_data"] = serde_json::json!("none");
        })
        .await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/usd-yield".into(),
            api_key: Some("k-1".into()),
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        let now = chrono::Utc::now().timestamp();
        let mut feed = crate::feed::MachineFeed::default();
        feed.positions
            .insert(POS_A.into(), position_payload(POS_A, "normal"));
        feed.severities
            .insert(POS_A.into(), crate::feed::Severity::Normal);
        feed.last_success_unix = Some(now - 10);
        svc.inner
            .feed
            .insert_package_for_test("demo", "dialectic/usd-yield", feed);

        let v = text_of(
            &svc.get_market_context(Parameters(GetMarketContextArgs {
                machine: Some("demo".into()),
                refresh: None,
                detail: None,
            }))
            .await
            .unwrap(),
        );
        let positions = v["package_feeds"][0]["positions"].as_array().unwrap();
        let pb = positions
            .iter()
            .find(|p| p["position_id"] == POS_B)
            .unwrap_or_else(|| panic!("{v}"));
        assert_eq!(pb["no_curator_data_by_design"], true, "{pb}");
        assert!(pb.get("missing_from_feed").is_none(), "{pb}");
        assert!(
            !v["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains(POS_B)),
            "no absence warning: {v}"
        );
    }

    #[tokio::test]
    async fn content_only_installs_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let res = svc
            .install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: "dialectic/starter-kit".into(),
                api_key: None,
                accept_issues: None,
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert_eq!(v["installed"]["content_only"], true);
        assert!(
            v["installed"]["feed_poller"]
                .as_str()
                .unwrap()
                .starts_with("not_applicable")
        );
        assert_eq!(v["declared_runtime_requirements"], 1);
        // False, not null: this fixture is the Starter Kit, schema 3 with no `subscription` block, and at that major the absence of the block that charged is the declaration of free.
        // "The manifest never said" stays distinguishable from "the curator said free" (UndeclaredAtFour; see `a_schema_4_package_with_no_access_is_unknown`).
        assert_eq!(v["access"]["requires_paid_entitlement"], false);
        // Still null, deliberately: schema 3 has no `min_tier` field, so reporting one would invent a tier the curator never wrote.
        assert!(v["access"]["min_tier"].is_null());
        // No feed demanded, no "not composed" scare for a content-only Orbit.
        assert!(!v["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str()
                .unwrap()
                .contains("NONE of this package's positions")
        }));
    }

    #[cfg(feature = "write")]
    fn paid_ops_manifest() -> serde_json::Value {
        let mut raw = demo_manifest(
            crate::onboard::corridor::BASIC_OPS,
            Some("http://127.0.0.1:1"),
        );
        if let Some(positions) = raw["chains"]["8453"]["positions"].as_array_mut() {
            // Real vault addrs (not 0x…aaa): the transpiler re-parses
            // `${position.vault_address}` through YAML, and a tiny hex
            // becomes an integer so Address parse fails. Position ids
            // must be U256 strings — `pkg-pos-a` dies after transpile.
            const VAULTS: [&str; 2] = [
                "0x31a5684983eee865d943a696aac155363ba024f9",
                "0xbeef050ecd6a16c4e7bffbb52ebba7846c4b8cd4",
            ];
            for (i, p) in positions.iter_mut().enumerate() {
                let o = p.as_object_mut().unwrap();
                o.remove("tags");
                o.insert(
                    "positionId".into(),
                    serde_json::json!((1000 + i).to_string()),
                );
                if let Some(vars) = o.get_mut("vars").and_then(|v| v.as_object_mut()) {
                    vars.insert("vault_address".into(), serde_json::json!(VAULTS[i]));
                }
                o.insert("positionTokens".into(), serde_json::json!([VAULTS[i]]));
            }
        }
        raw["chains"]["8453"]["config"] = serde_json::json!({
            "unsigned_math_helper_address": "0x0000000000000000000000000000000000000ca2",
        });
        // Like the real basic-ops manifest, declare its verbs' directions (ops, none increasing): a package with positions and no directions is an undeclared venue and needs a mandate.
        raw["directions"] = serde_json::json!({
            "approve_spender": "neutral",
            "cancel_approval": "neutral",
        });
        on_mainnet(raw)
    }

    #[cfg(feature = "write")]
    fn copy_tree(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for e in std::fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            let to = dst.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_tree(&e.path(), &to);
            } else {
                std::fs::copy(e.path(), to).unwrap();
            }
        }
    }

    /// The reviewed-pin Morpho vault-v1 slice under
    /// `tests/fixtures/compose-integrations` — enough for the transpiler
    /// to emit a rootfile without cloning the public repo.
    #[cfg(feature = "write")]
    fn stage_integrations(dir: &std::path::Path) -> std::path::PathBuf {
        let staged = dir.join("integrations");
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/compose-integrations"
        );
        copy_tree(std::path::Path::new(fixture), &staged);
        staged
    }

    /// Continuity mock that also lets L2 venue audit and helper-code
    /// checks pass: `allowedInstrRoot` is the live root, `asset()` is
    /// the demo-manifest USDC, and `eth_getCode` returns bytecode.
    #[cfg(feature = "write")]
    async fn compose_ready_rpc(live_root: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        compose_ready_rpc_for_chain(live_root, 1).await
    }

    #[cfg(feature = "write")]
    async fn compose_ready_rpc_for_chain(
        live_root: &'static str,
        chain_id: u64,
    ) -> (String, tokio::task::JoinHandle<()>) {
        compose_ready_rpc_full(live_root, chain_id, None).await
    }

    /// The same, with no code at `missing` (a module the owner's setup approval hasn't created yet).
    #[cfg(feature = "write")]
    pub(crate) async fn compose_ready_rpc_without_code_at(
        live_root: &'static str,
        missing: alloy::primitives::Address,
    ) -> (String, tokio::task::JoinHandle<()>) {
        compose_ready_rpc_full(live_root, 1, Some(missing)).await
    }

    #[cfg(feature = "write")]
    async fn compose_ready_rpc_full(
        live_root: &'static str,
        chain_id: u64,
        missing: Option<alloy::primitives::Address>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let missing = missing.map(|a| format!("{a:?}").to_lowercase());
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let chain_hex = format!("0x{chain_id:x}");
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let body_at = loop {
                    let n = stream.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..body_at]);
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buf.len() < body_at + content_len {
                    let n = stream.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let req: serde_json::Value =
                    serde_json::from_slice(&buf[body_at..body_at + content_len]).unwrap();
                let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
                let method = req["method"].as_str().unwrap_or("");
                let params = req["params"].as_array();
                let tx = params.and_then(|p| p.first()).and_then(|v| v.as_object());
                let input = tx
                    .and_then(|t| t.get("input").or_else(|| t.get("data")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let asked = params
                    .and_then(|p| p.first())
                    .and_then(|v| v.as_str())
                    .map(|a| a.to_lowercase());
                let no_code_there =
                    (method == "eth_getCode" && asked.is_some() && asked == missing)
                        || (method == "eth_call"
                            && missing.is_some()
                            && tx
                                .and_then(|t| t.get("to"))
                                .and_then(|v| v.as_str())
                                .map(|a| a.to_lowercase())
                                == missing);
                let result = if no_code_there {
                    "0x"
                } else if method == "eth_getCode" {
                    "0x6080604052"
                } else if method == "eth_call" && input == "0x27f99dfe" {
                    live_root
                } else if method == "eth_call" && input.starts_with("0x38d52e0f") {
                    // ERC-4626 asset() — both demo positions claim Base USDC.
                    "0x000000000000000000000000833589fcd6edb6e08f4c7c32d4f71b54bda02913"
                } else if method == "eth_call" && input.starts_with("0x22507674") {
                    // The configured module is a factory module (it exists; a batch for a missing one this Safe wouldn't create is refused).
                    "0x0000000000000000000000000000000000000000000000000000000000000001"
                } else if method == "eth_chainId" {
                    &chain_hex
                } else if method == "eth_blockNumber" {
                    "0x1"
                } else {
                    "0x0000000000000000000000000000000000000000000000000000000000000000"
                };
                let body = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result,
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (url, task)
    }

    #[cfg(feature = "write")]
    pub(crate) async fn paid_compose_service(
        dir: &std::path::Path,
    ) -> (Service, tokio::task::JoinHandle<()>) {
        let (svc, rpc_task) = corridor_compose_kit(dir).await;
        activate_yield_mandate(&svc);
        (svc, rpc_task)
    }

    #[cfg(feature = "write")]
    fn activate_yield_mandate(svc: &Service) {
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(true),
            no_review: false,
        };
        let doc = crate::policy::profile::derive(&profile, vec!["demo".into(), "second".into()], 1)
            .expect("derives");
        svc.pipeline()
            .mandates
            .activate_global(&doc)
            .expect("activates");
    }

    #[cfg(feature = "write")]
    fn corridor_report(
        reached: crate::onboard::quick_setup::QuickSetupState,
    ) -> crate::onboard::runner::RunReport {
        use crate::onboard::runner::RunReport;
        use alloy::primitives::Address;
        let safe: Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        let module: Address = "0x0000000000000000000000000000000000000002"
            .parse()
            .unwrap();
        RunReport {
            chain: "mainnet".into(),
            reached,
            lines: vec![],
            stopped: None,
            stopped_state: Some(reached),
            stop_kind: None,
            complete: false,
            safe: Some(safe),
            module: Some(module),
            deploy_block: None,
        }
    }

    #[cfg(feature = "write")]
    fn corridor_inputs(tier: &str) -> crate::onboard::quick_setup::QuickSetupInputs {
        use crate::onboard::quick_setup::QuickSetupInputs;
        use alloy::primitives::Address;
        QuickSetupInputs {
            signers: vec![
                "0x0000000000000000000000000000000000000001"
                    .parse::<Address>()
                    .unwrap(),
            ],
            threshold: 1,
            tier: Some(tier.into()),
            preset: None,
            balance_anchor: None,
            allow_debt: Some(true),
        }
    }

    /// What the key-then-install curator saw: catalog reads without and with a key, and key requests.
    #[cfg(feature = "write")]
    #[derive(Default)]
    struct KeyCuratorSeen {
        catalog_without_key: usize,
        catalog_with_key: usize,
        registers: usize,
    }

    /// The setup run that also sets the key up never answers with a failed install beside the key:
    /// against a curator that refuses its catalog without a key, the installs tried before the key
    /// existed are tried once more in the same call, with one key request. The curator override is
    /// process-wide, so the run happens in a child process.
    #[cfg(feature = "write")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_that_sets_the_key_up_installs_in_the_same_call() {
        use std::sync::{Arc, Mutex};
        let fixtures = tempfile::tempdir().unwrap();
        let seeded = base_packages_service(fixtures.path()).await;
        let safe = seeded.settings().machines["demo"].safe;
        // A catalog read over the network must be the curator's signed envelope.
        let mut envelope: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures.path().join("catalog.json")).unwrap(),
        )
        .unwrap();
        envelope["curator"] = serde_json::json!({"id": "dialectic", "pubkey": crate::packages::test_support::VECTORS_ADDR});
        crate::packages::test_support::signed_catalog_fixture(
            &mut envelope,
            "makina-package-catalog/1/catalog",
        );
        let catalog = envelope.to_string();
        let seen: Arc<Mutex<KeyCuratorSeen>> = Default::default();
        let (counts, body) = (seen.clone(), catalog.clone());
        let app = axum::Router::new()
            .route(
                "/v1/register",
                axum::routing::post({
                    let counts = counts.clone();
                    move || {
                        counts.lock().unwrap().registers += 1;
                        async move {
                            axum::Json(serde_json::json!({
                                "receipt": {"key_id": "k1", "last4": "abcd", "expires_ns": 0,
                                            "safe": safe.to_checksum(None)},
                                "secret": {"api_key": "dlk_free_abcd"},
                                "key_state": "confirmed",
                            }))
                        }
                    }
                }),
            )
            .route(
                "/v1/catalog",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let keyed = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.contains("dlk_free_abcd"));
                    {
                        let mut c = counts.lock().unwrap();
                        if keyed {
                            c.catalog_with_key += 1;
                        } else {
                            c.catalog_without_key += 1;
                        }
                    }
                    let body = body.clone();
                    async move {
                        if keyed {
                            (
                                axum::http::StatusCode::OK,
                                [("content-type", "application/json")],
                                body,
                            )
                        } else {
                            (
                                axum::http::StatusCode::UNAUTHORIZED,
                                [("content-type", "application/json")],
                                r#"{"error":"missing_key"}"#.to_string(),
                            )
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().to_path_buf();
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::tests::package_tools::key_then_install_probe",
                    "--ignored",
                    "--nocapture",
                ])
                .env("ORBIT_TEST_CURATOR_URL", &origin)
                .env(
                    "ORBIT_TEST_KEY_THEN_INSTALL_OPERATOR_KEY",
                    alloy::hex::encode(
                        alloy::signers::local::PrivateKeySigner::random().to_bytes(),
                    ),
                )
                // The child never sees this machine's own Orbit.
                .env("HOME", &home_path)
                .env_remove("ORBIT_STATE_DIR")
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        server.abort();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.registers, 1, "one key request in the run");
        assert!(
            seen.catalog_without_key >= 1,
            "the install was tried before the key existed"
        );
        assert!(seen.catalog_with_key >= 1, "and again with the key");
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    #[ignore = "invoked in an isolated process by a_run_that_sets_the_key_up_installs_in_the_same_call"]
    async fn key_then_install_probe() {
        use crate::onboard::corridor;
        use crate::onboard::quick_setup::QuickSetupState;
        let origin = std::env::var("ORBIT_TEST_CURATOR_URL").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let seeded = base_packages_service(dir.path()).await;
        let mut settings = seeded.settings();
        settings.packages.catalog_url = Some(format!("{origin}/v1/catalog"));
        settings.signer =
            crate::settings::SignerConfig::PrivateKey(crate::settings::PrivateKeySignerConfig {
                env: "ORBIT_TEST_KEY_THEN_INSTALL_OPERATOR_KEY".into(),
            });
        settings.mcp.dev_mode = true;
        // A first setup: nothing composed yet, the package choice still open.
        settings.machines.get_mut("demo").unwrap().rootfile = None;
        super::assert_hermetic(&settings, dir.path());
        let svc = Service::new(settings).await.unwrap();
        let cfg = svc.settings().machines["demo"].clone();
        let state = svc.settings().state_dir();
        crate::onboard::setup_plan::record(
            &state,
            "base",
            &crate::onboard::setup_plan::SetupPlan {
                package_ids: vec![corridor::STARTER_KIT.into()],
                proposal_transport: crate::onboard::setup_plan::default_transport("base"),
            },
        )
        .unwrap();
        std::fs::write(
            svc.settings().config_path(),
            toml::to_string(&svc.settings()).unwrap(),
        )
        .unwrap();
        assert!(
            svc.inner
                .credentials
                .key_for_safe("dialectic", cfg.safe)
                .is_none()
        );
        let report = crate::onboard::runner::RunReport {
            chain: "base".into(),
            reached: QuickSetupState::ModuleDeployed,
            lines: vec![],
            stopped: None,
            stopped_state: Some(QuickSetupState::ModuleDeployed),
            stop_kind: None,
            complete: false,
            safe: Some(cfg.safe),
            module: Some(cfg.module),
            deploy_block: None,
        };
        let out = svc
            .apply_north_star_corridor(
                "base",
                &report,
                &corridor_inputs("free"),
                Default::default(),
            )
            .await;
        super::assert_hermetic(&svc.settings(), dir.path());
        // The key was set up in this call, and nothing in the answer says an install failed.
        assert!(
            svc.inner
                .credentials
                .key_for_safe("dialectic", cfg.safe)
                .is_some(),
            "{out}"
        );
        assert!(out["credential_step"].is_null(), "{out}");
        assert_eq!(out["package_selection_required"], true, "{out}");
        let rows = out["packages"].as_array().cloned().unwrap_or_default();
        assert!(
            rows.iter()
                .any(|r| r["package_id"] == corridor::STARTER_KIT && r["ok"] == true),
            "{out}"
        );
        assert!(
            rows.iter()
                .all(|r| r["ok"] != false && r["credential_required"] != true),
            "{out}"
        );
        assert!(!out.to_string().contains("missing_key"), "{out}");
        assert!(
            crate::tools::write_tools::corridor_failure_next_for_tests(&out)
                .is_none_or(|n| !n.starts_with("Package installation failed")),
            "{out}"
        );
        assert!(
            svc.inner
                .packages
                .list("demo")
                .unwrap_or_default()
                .iter()
                .any(|p| p.package_id == corridor::STARTER_KIT)
        );
    }

    /// The corridor, not the gate function: the first sitting installs `basic-ops-subscribe` and the batch sitting presses `compose_root` with no mandate; a skip is a product miss.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn basic_tier_corridor_installs_basic_ops_and_composes() {
        use crate::onboard::corridor;
        use crate::onboard::quick_setup::QuickSetupState;

        let dir = tempfile::tempdir().unwrap();
        let seeded = unrooted_packages_service(dir.path()).await;
        let cat_path = dir.path().join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cat_path).unwrap()).unwrap();
        catalog["packages"]
            .as_array_mut()
            .unwrap()
            .push(paid_ops_manifest());
        std::fs::write(&cat_path, catalog.to_string()).unwrap();
        let svc = Service::new(seeded.settings()).await.unwrap();
        let demo = svc.settings().machines["demo"].safe;
        let _ =
            svc.inner
                .credentials
                .store("dialectic", "k-test", "http://127.0.0.1:1", 1, Some(demo));

        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: "10000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(true),
            no_review: false,
        };
        let doc = crate::policy::profile::derive(&profile, vec!["demo".into(), "second".into()], 1)
            .expect("derives");
        svc.pipeline()
            .mandates
            .activate_global(&doc)
            .expect("activates");
        assert!(
            svc.pipeline().mandates.active_global().is_some(),
            "the sitting this test is about: a signed mandate is already active"
        );

        // This synthetic manifest explicitly supports mainnet. The real Base-only
        // subscription rail is not a mainnet default; exercise explicit selection.
        let mut plan = crate::onboard::setup_plan::default_for_chain("mainnet").unwrap();
        plan.package_ids.push(corridor::BASIC_OPS.into());
        crate::onboard::setup_plan::record(&svc.settings().state_dir(), "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&svc.settings().state_dir(), "mainnet")
            .unwrap();
        // The corridor reloads real config. Persist this test's in-memory
        // fixture so the reload validates the same scopes/RPCs/packages.
        std::fs::write(
            svc.settings().config_path(),
            toml::to_string(&svc.settings()).unwrap(),
        )
        .unwrap();
        let corridor_out = svc
            .apply_north_star_corridor(
                "mainnet",
                &corridor_report(QuickSetupState::MandateSigned),
                &corridor_inputs("basic"),
                Default::default(),
            )
            .await;
        let pkgs = corridor_out["packages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            pkgs.iter().any(|p| {
                p["package_id"] == corridor::STARTER_KIT
                    && (p["ok"] == true || p["already"] == true)
            }),
            "basic/pro still records starter-kit: {pkgs:?}"
        );
        assert!(
            pkgs.iter().any(|p| {
                p["package_id"] == corridor::BASIC_OPS && (p["ok"] == true || p["already"] == true)
            }),
            "basic/pro must install {}: {pkgs:?}",
            corridor::BASIC_OPS
        );

        let composed = &corridor_out["composed"];
        assert_ne!(
            composed["skipped"], true,
            "a signed mandate at MandateSigned must compose, not skip: {composed}"
        );
        assert!(
            composed.get("ok").is_some() || composed.get("error").is_some(),
            "compose_root must have been pressed: {composed}"
        );
        if let Some(err) = composed["error"].as_str() {
            assert!(
                !err.contains("no library loaded"),
                "compose_root refused for lack of the library it produces: {err}"
            );
        }
    }

    /// The objective is a root: mandate + live zero root + staged integrations + `basic-ops-subscribe` must write a rootfile so a later owner batch can carry `setAllowedInstrRoot`.
    #[cfg(feature = "write")]
    /// Composition never creates a module: a first composition for a Safe whose module the owner's setup approval will create delivers nothing signable and no creation call, with the probe off.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn compose_never_creates_a_module_and_delivers_nothing_signable_without_one() {
        use crate::onboard::corridor;
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task) = paid_compose_service(dir.path()).await;
        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: corridor::BASIC_OPS.to_string(),
            api_key: Some("k-1".into()),
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("basic-ops installs");
        let module = svc.machine_cfg("demo").unwrap().module;
        let (url, missing_task) = compose_ready_rpc_without_code_at(
            "0x0000000000000000000000000000000000000000000000000000000000000000",
            module,
        )
        .await;
        let mut settings = svc.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        let providers = crate::chain::Providers::from_settings(&settings)
            .await
            .unwrap();
        {
            let mut ctx = svc.inner.pipeline.write().unwrap();
            ctx.providers = providers.clone();
            ctx.settings = settings.clone();
        }
        *svc.inner.providers.write().unwrap() = providers;
        *svc.inner.settings.write().unwrap() = settings;
        let composed = svc
            .compose_root(Parameters(
                serde_json::from_value::<ComposeRootArgs>(serde_json::json!({
                    "safe": "demo",
                    "add_packages": [{"package_id": corridor::BASIC_OPS}],
                    "include_requirements": true,
                    "probe": false,
                }))
                .unwrap(),
            ))
            .await;
        rpc_task.abort();
        missing_task.abort();
        let text = match &composed {
            Ok(r) => serde_json::to_string(&text_of(r)).unwrap(),
            Err(e) => format!("{e:?}"),
        };
        assert!(
            !text.contains(crate::onboard::setup_batch::CREATE_MODULE_FREE_SIG)
                && !text
                    .contains(crate::onboard::setup_batch::ORBIT_PROVIDER_CREATE_MODULE_FREE_SIG)
                && !text.contains("createModuleFree"),
            "composition planned a module creation: {text}"
        );
        if let Ok(r) = &composed {
            let v = text_of(r);
            assert_eq!(v["installation"], true, "{v}");
            assert!(v["tx_builder_json"].is_null(), "nothing signable: {v}");
        }
    }

    /// `compose_root` runs the label guard on a relabel: two packages declaring the same positions with only different labels are refused with the guard's words before anything is built.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn compose_root_runs_the_label_guard_on_a_relabel() {
        use crate::onboard::corridor;
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task) = paid_compose_service(dir.path()).await;
        let mut twin = paid_ops_manifest();
        twin["package_id"] = serde_json::json!("dialectic/basic-ops-twin");
        for p in twin["chains"]["1"]["positions"].as_array_mut().unwrap() {
            let label = p["vars"]["label"].as_str().unwrap().to_string();
            p["vars"]["label"] = serde_json::json!(format!("{label} 2"));
        }
        // The template both packages' positions use, read from the manifest
        // rather than named here (protocol_generic_guard reads this file).
        let key = twin["chains"]["1"]["positions"][0]["instructionKey"]
            .as_str()
            .unwrap()
            .to_string();
        sign_manifest(&mut twin, VECTORS_KEY);
        let cat_path = dir.path().join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cat_path).unwrap()).unwrap();
        catalog["packages"].as_array_mut().unwrap().push(twin);
        std::fs::write(&cat_path, catalog.to_string()).unwrap();
        for id in [corridor::BASIC_OPS, "dialectic/basic-ops-twin"] {
            svc.install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: id.to_string(),
                api_key: Some("k-1".into()),
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .unwrap_or_else(|e| panic!("{id} installs: {e:?}"));
        }
        let template = dir
            .path()
            .join(format!("integrations/instructions/{key}.yaml"));
        let mut body = std::fs::read_to_string(&template).unwrap();
        body.push_str("# a later ref uses the label in an input:\n      memo: ${position.label}\n");
        std::fs::write(&template, body).unwrap();
        let composed = svc
            .compose_root(Parameters(
                serde_json::from_value::<ComposeRootArgs>(serde_json::json!({
                    "safe": "demo",
                    "add_packages": [
                        {"package_id": corridor::BASIC_OPS},
                        {"package_id": "dialectic/basic-ops-twin"},
                    ],
                    "include_requirements": true,
                    "probe": false,
                }))
                .unwrap(),
            ))
            .await;
        rpc_task.abort();
        let err = composed.expect_err("the guard refuses");
        assert!(
            err.message
                .contains("Only the label differs: install the package version that matches."),
            "{err:?}"
        );
    }

    /// Composition never reads a prediction that could plan a creation, and
    /// refuses a missing module wherever it would deliver a signable batch.
    #[test]
    fn composition_never_plans_a_module_creation() {
        const SRC: &str = include_str!("compose_tools.rs");
        let prod = SRC.split("\n#[cfg(test)]").next().unwrap();
        assert!(
            !prod.contains("ModulePrediction::Read"),
            "only onboarding may plan a creation"
        );
        assert!(!prod.contains("module_prediction("));
        assert!(prod.contains("if module_missing && (checkout.is_some() || live_root != alloy::primitives::B256::ZERO)"));
        assert!(prod.contains("if module_missing && !installing"));
        assert!(prod.contains(".fork_only_module_creation(&session, &machine, &cfg)"));
        // Only onboarding builds a live prediction.
        let onboard = include_str!("onboard_tools.rs");
        assert!(onboard.contains("ModulePrediction::Read {"));
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn basic_ops_compose_root_writes_a_rootfile() {
        use crate::onboard::corridor;

        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task) = paid_compose_service(dir.path()).await;

        svc.install_package(Parameters(InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: corridor::BASIC_OPS.to_string(),
            api_key: Some("k-1".into()),
            accept_issues: Some(true),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("basic-ops must install — compose has nothing to root otherwise");

        let composed = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: Some("demo".into()),
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: corridor::BASIC_OPS.to_string(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: Some(false),
                accept_inoperable: None,
                probe: Some(false),
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await;
        rpc_task.abort();
        let res = composed.unwrap_or_else(|e| panic!("compose_root must run: {e}"));
        let v = text_of(&res);
        assert_ne!(v["root_diff"]["new_root"], serde_json::Value::Null, "{v}");
        let rootfile = v["reproducibility"]["rootfile_file"].as_str().unwrap_or("");
        assert!(
            !rootfile.is_empty() && std::path::Path::new(rootfile).is_file(),
            "compose must leave a loadable rootfile: {v}"
        );
        assert_eq!(
            v["installation"], true,
            "a brand-new Safe is an installation sitting: {v}"
        );
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    #[ignore = "manual acceptance: requires ORBIT_REAL_PACKAGE_INTEGRATIONS exported at the reviewed production pin"]
    async fn published_package_install_compose_remove_matrix() {
        let source = std::env::var("ORBIT_REAL_PACKAGE_INTEGRATIONS")
            .expect("explicit reviewed source tree required");
        let manifests: Vec<serde_json::Value> = [
            include_str!("../../tests/fixtures/rc18-real-packages/borrow-0.11.7.json"),
            include_str!("../../tests/fixtures/rc18-real-packages/btc-yield-0.10.1.json"),
            include_str!("../../tests/fixtures/rc18-real-packages/usd-yield-0.12.1.json"),
        ]
        .iter()
        .map(|raw| serde_json::from_str(raw).unwrap())
        .collect();
        for raw in &manifests {
            let m = crate::packages::verify_manifest(raw).unwrap();
            assert_eq!(
                format!("{:?}", m.curator.pubkey),
                crate::packages::catalog::BUILTIN_CURATOR_PINS[0].1
            );
        }
        for (chain_name, chain_id) in [("mainnet", 1_u64), ("base", 8453_u64)] {
            for yield_id in ["dialectic/btc-yield", "dialectic/usd-yield"] {
                for reverse in [false, true] {
                    let dir = tempfile::tempdir().unwrap();
                    let (seed, mut rpc_task) = paid_compose_service(dir.path()).await;
                    std::fs::write(
                        dir.path().join("catalog.json"),
                        serde_json::json!({"schema_version":"1", "packages":manifests}).to_string(),
                    )
                    .unwrap();
                    let mut settings = seed.settings();
                    settings.packages.trusted_curators.clear();
                    if chain_id != 1 {
                        rpc_task.abort();
                        let (url, task) = compose_ready_rpc_for_chain(
                            "0x0000000000000000000000000000000000000000000000000000000000000000",
                            chain_id,
                        )
                        .await;
                        rpc_task = task;
                        settings
                            .rpc_urls
                            .insert(chain_name.into(), crate::settings::Endpoints::One(url));
                        settings.machines.get_mut("demo").unwrap().chain = chain_name.into();
                    }
                    let copied = dir.path().join("real-integrations");
                    copy_tree(std::path::Path::new(&source), &copied);
                    settings.compose.as_mut().unwrap().integrations_dir =
                        copied.display().to_string();
                    let svc = Service::new(settings).await.unwrap();
                    let ids = if reverse {
                        [yield_id, "dialectic/borrow"]
                    } else {
                        ["dialectic/borrow", yield_id]
                    };
                    for id in [ids[0], ids[1], ids[1]] {
                        svc.install_package(Parameters(InstallPackageArgs {
                            machine: Some("demo".into()),
                            package_id: id.into(),
                            api_key: Some("local-entitlement-test-only".into()),
                            accept_issues: Some(true),
                            deep_audit: None,
                            allow_older_version: None,
                        }))
                        .await
                        .expect("real signed package install with simulated local entitlement");
                    }
                    assert_eq!(svc.inner.packages.list("demo").unwrap().len(), 2);
                    let mut roots = std::collections::BTreeMap::new();
                    for selection in [
                        vec![ids[0]],
                        vec![ids[1]],
                        ids.to_vec(),
                        vec![ids[1], ids[0]],
                    ] {
                        let args = serde_json::from_value(serde_json::json!({"safe":"demo", "add_packages":selection.iter().map(|id| serde_json::json!({"package_id":id})).collect::<Vec<_>>(), "keep_existing":false,"include_requirements":false,"probe":false})).unwrap();
                        let result = text_of(
                            &svc.compose_root(Parameters(args))
                                .await
                                .expect("published package composition"),
                        );
                        let label = if selection.len() == 2 {
                            "combined"
                        } else {
                            selection[0]
                        };
                        if let Some(previous) =
                            roots.insert(label.to_string(), result["root_diff"]["new_root"].clone())
                        {
                            assert_eq!(previous, result["root_diff"]["new_root"]);
                        }
                        if selection.len() == 2 {
                            let expected = if chain_id == 8453 {
                                1
                            } else if yield_id == "dialectic/btc-yield" {
                                2
                            } else {
                                3
                            };
                            assert_eq!(
                                result["root_diff"]["shared_sources"]
                                    .as_object()
                                    .unwrap()
                                    .len(),
                                expected
                            );
                        }
                    }
                    svc.remove_package(Parameters(RemovePackageArgs {
                        machine: Some("demo".into()),
                        package_id: ids[0].into(),
                    }))
                    .await
                    .unwrap();
                    let args = serde_json::from_value(serde_json::json!({"safe":"demo", "keep_existing":false,"include_requirements":false,"probe":false})).unwrap();
                    let result = text_of(
                        &svc.compose_root(Parameters(args))
                            .await
                            .expect("remaining package composes"),
                    );
                    assert_eq!(result["root_diff"]["new_root"], roots[ids[1]]);
                    let installed = svc.inner.packages.list("demo").unwrap();
                    let provenance = crate::packages::provenance::build(chain_id, &[], &installed);
                    assert!(
                        provenance
                            .governors
                            .values()
                            .all(|claims| claims.len() == 1 && claims[0].package_id == ids[1])
                    );
                    println!(
                        "REAL_PACKAGE_MATRIX {chain_name} {yield_id} reverse={reverse} roots={roots:?}"
                    );
                    rpc_task.abort();
                }
            }
        }
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn signed_overlap_installs_composes_and_retains_remaining_governor() {
        async fn compose(svc: &Service, ids: &[&str]) -> serde_json::Value {
            let args = serde_json::from_value(serde_json::json!({
                "safe": "demo", "add_packages": ids.iter().map(|id| serde_json::json!({"package_id":id})).collect::<Vec<_>>(),
                "keep_existing": false, "include_requirements": false, "probe": false
            })).unwrap();
            text_of(
                &svc.compose_root(Parameters(args))
                    .await
                    .expect("real local transpilation"),
            )
        }
        let dir = tempfile::tempdir().unwrap();
        let (seeded, rpc_task) = paid_compose_service(dir.path()).await;
        let mut manifests = Vec::new();
        for id in [
            "dialectic/yield-overlap-test",
            "dialectic/borrow-overlap-test",
        ] {
            let mut manifest = paid_ops_manifest();
            manifest["package_id"] = serde_json::json!(id);
            sign_manifest(&mut manifest, VECTORS_KEY);
            manifests.push(manifest);
        }
        std::fs::write(
            dir.path().join("catalog.json"),
            serde_json::json!({"schema_version":"1", "packages":manifests}).to_string(),
        )
        .unwrap();
        let svc = Service::new(seeded.settings()).await.unwrap();

        let yield_id = "dialectic/yield-overlap-test";
        let borrow_id = "dialectic/borrow-overlap-test";
        for id in [yield_id, borrow_id, borrow_id] {
            svc.install_package(Parameters(InstallPackageArgs {
                machine: Some("demo".into()),
                package_id: id.into(),
                api_key: Some("k-1".into()),
                accept_issues: Some(true),
                deep_audit: None,
                allow_older_version: None,
            }))
            .await
            .expect("signed fixture install");
        }
        let installed = svc.inner.packages.list("demo").unwrap();
        assert_eq!(installed.len(), 2, "repeat install is an upsert");
        let yield_only = compose(&svc, &[yield_id]).await;
        let borrow_only = compose(&svc, &[borrow_id]).await;
        let union = compose(&svc, &[yield_id, borrow_id]).await;
        let reversed = compose(&svc, &[borrow_id, yield_id]).await;
        let root = &yield_only["root_diff"]["new_root"];
        assert!(!root.is_null());
        for value in [&borrow_only, &union, &reversed] {
            assert_eq!(&value["root_diff"]["new_root"], root);
        }
        let shared = union["root_diff"]["shared_sources"].as_object().unwrap();
        assert_eq!(shared.len(), 2);
        for contributors in shared.values() {
            assert_eq!(
                contributors,
                &serde_json::json!([
                    format!("package:{borrow_id}"),
                    format!("package:{yield_id}")
                ])
            );
        }
        assert_eq!(
            union["root_diff"]["shared_sources"],
            reversed["root_diff"]["shared_sources"]
        );
        let provenance = crate::packages::provenance::build(1, &[], &installed);
        assert!(
            provenance
                .governors
                .values()
                .all(|claims| claims.len() == 2)
        );
        assert_eq!(provenance.governors.len(), 2);
        svc.remove_package(Parameters(RemovePackageArgs {
            machine: Some("demo".into()),
            package_id: yield_id.into(),
        }))
        .await
        .unwrap();
        let remaining = svc.inner.packages.list("demo").unwrap();
        let after = crate::packages::provenance::build(1, &[], &remaining);
        assert_eq!(after.governors.len(), 2);
        assert!(
            after
                .governors
                .values()
                .all(|claims| claims.len() == 1 && claims[0].package_id == borrow_id)
        );
        let remaining_root = compose(&svc, &[borrow_id]).await;
        assert_eq!(&remaining_root["root_diff"]["new_root"], root);
        assert_eq!(
            remaining_root["root_diff"]["shared_sources"],
            serde_json::json!({})
        );
        rpc_task.abort();
    }

    /// The corridor sitting, not a hand-pressed compose: basic/pro with a
    /// signed mandate must leave a rootfile on `demo` so the owner batch
    /// can carry `setAllowedInstrRoot`.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn basic_ops_corridor_writes_a_rootfile() {
        use crate::onboard::corridor;
        use crate::onboard::quick_setup::QuickSetupState;

        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task) = paid_compose_service(dir.path()).await;
        // The wait between actions is chosen during setup.
        crate::setup::cooldowns::save(&svc.settings().state_dir(), 1, 120).unwrap();
        // This synthetic manifest explicitly supports mainnet. The real Base-only
        // subscription rail is not a mainnet default; exercise explicit selection.
        let mut plan = crate::onboard::setup_plan::default_for_chain("mainnet").unwrap();
        plan.package_ids.push(corridor::BASIC_OPS.into());
        crate::onboard::setup_plan::record(&svc.settings().state_dir(), "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&svc.settings().state_dir(), "mainnet")
            .unwrap();
        // The corridor reloads real config. Persist this test's in-memory
        // fixture so the reload validates the same scopes/RPCs/packages.
        std::fs::write(
            svc.settings().config_path(),
            toml::to_string(&svc.settings()).unwrap(),
        )
        .unwrap();
        let corridor_out = svc
            .apply_north_star_corridor(
                "mainnet",
                &corridor_report(QuickSetupState::MandateSigned),
                &corridor_inputs("basic"),
                Default::default(),
            )
            .await;
        rpc_task.abort();

        let pkgs = corridor_out["packages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            pkgs.iter().any(|p| {
                p["package_id"] == corridor::BASIC_OPS && (p["ok"] == true || p["already"] == true)
            }),
            "corridor must install {}: {pkgs:?}",
            corridor::BASIC_OPS
        );

        let composed = &corridor_out["composed"];
        assert_eq!(
            composed["ok"], true,
            "paid corridor must compose a root, not merely press the button: {composed}"
        );
        let res = &composed["result"];
        assert_ne!(
            res["root_diff"]["new_root"],
            serde_json::Value::Null,
            "compose must name the new root: {composed}"
        );
        let rootfile = res["reproducibility"]["rootfile_file"]
            .as_str()
            .unwrap_or("");
        assert!(
            !rootfile.is_empty() && std::path::Path::new(rootfile).is_file(),
            "corridor must leave a loadable rootfile: {composed}"
        );
        assert_eq!(
            res["installation"], true,
            "a brand-new Safe is an installation sitting: {composed}"
        );

        let generated = &corridor_out["generated"];
        assert_eq!(
            generated["ok"], true,
            "the owner batch must still be produced after compose (sim may be NOT verified): {generated}"
        );
        let batch = &generated["result"];
        assert_eq!(
            batch["installs_root"], true,
            "paid sitting: setAllowedInstrRoot rides the one owner batch: {batch}"
        );
        let calls = batch["calls"].to_string();
        assert!(
            calls.contains("setAllowedInstrRoot"),
            "the batch must name the root call: {batch}"
        );
    }

    /// Omitted `add_packages` on an unrooted Safe with a confirmed selection means "the selection", treated as explicit; otherwise omitted still means "everything installed".
    #[test]
    fn compose_selection_defaults_to_the_confirmed_plan_only_while_unrooted() {
        use crate::onboard::setup_plan::{ProposalTransport, SetupPlan};
        let plan = SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into(), "dialectic/usd-yield".into()],
            proposal_transport: ProposalTransport::OwnerExport,
        };
        let (list, source) = super::resolve_compose_selection(None, Some(&plan));
        assert_eq!(source, super::SelectionSource::SetupPlan);
        let ids: Vec<_> = list
            .unwrap()
            .into_iter()
            .map(|p| (p.package_id, p.position_ids))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("dialectic/starter-kit".to_string(), None),
                ("dialectic/usd-yield".to_string(), None)
            ]
        );
        let (list, source) = super::resolve_compose_selection(None, None);
        assert!(list.is_none());
        assert_eq!(source, super::SelectionSource::Installed);
        let explicit = vec![ComposeAddPackage {
            package_id: "x/y".into(),
            position_ids: Some(vec!["p".into()]),
        }];
        let (list, source) = super::resolve_compose_selection(Some(explicit), Some(&plan));
        assert_eq!(source, super::SelectionSource::Explicit);
        assert_eq!(list.unwrap()[0].package_id, "x/y");
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_unrooted_compose_without_add_packages_uses_the_confirmed_selection() {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = compose_ready_rpc(ZERO_ROOT).await;
        let seeded = unrooted_packages_service(dir.path()).await;
        let staged = stage_integrations(dir.path());
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        let state = svc.settings().state_dir();
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::record(&state, "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&state, "mainnet").unwrap();
        let v = text_of(
            &svc.compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: None,
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: None,
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect("the confirmed selection composes"),
        );
        rpc_task.abort();
        assert_eq!(
            v["package_selection"], "the confirmed setup selection (`add_packages` was omitted)",
            "{v}"
        );
    }

    /// A confirmed setup selection whose packages declare no position and no runtime configuration on this chain is not told to "omit add_packages"; the remedy is to choose different packages for setup.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn an_empty_confirmed_selection_names_a_new_selection_not_omitting_add_packages() {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = compose_ready_rpc(ZERO_ROOT).await;
        let seeded = unrooted_packages_service(dir.path()).await;
        // Add a signed package with no positions AND no runtime requirements.
        let cat_path = dir.path().join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&cat_path).unwrap()).unwrap();
        let mut bare = content_only_manifest("dialectic/bare-kit");
        bare["chains"]["8453"]["runtime_requirements"] = serde_json::json!([]);
        catalog["packages"]
            .as_array_mut()
            .unwrap()
            .push(on_mainnet(bare));
        std::fs::write(&cat_path, serde_json::to_vec_pretty(&catalog).unwrap()).unwrap();
        let staged = stage_integrations(dir.path());
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/bare-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap();
        let state = svc.settings().state_dir();
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/bare-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::record(&state, "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&state, "mainnet").unwrap();
        let err = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: None,
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: None,
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect_err("nothing to compose");
        rpc_task.abort();
        assert!(
            !err.message.contains("Omit `add_packages`"),
            "the caller already omitted it: {}",
            err.message
        );
        assert!(
            err.message.contains("confirmed for setup"),
            "names the real cause: {}",
            err.message
        );
        let data = err.data.expect("structured remedy");
        assert_eq!(data["code"], "empty_setup_selection");
        assert_eq!(data["next_action"]["tool"], "select_setup_packages");
        assert_eq!(data["next_action"]["args"]["chain"], "mainnet");
    }

    /// A package that declares runtime configuration and no positions on this chain (`dialectic/starter-kit`) is a configuration-only sitting, not an empty-caliber refusal: on a fresh Safe the result says so plainly, sets no root, writes no rootfile, mentions no root call, and points at `generate_onboarding_batch`.
    /// Packages with positions take the ordinary path (`corridor_composes_without_a_mandate`).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_package_with_configuration_and_no_positions_composes_configuration_only() {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = compose_ready_rpc(ZERO_ROOT).await;
        let seeded = unrooted_packages_service(dir.path()).await;
        let staged = stage_integrations(dir.path());
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("the free starter kit installs");

        let calibers = svc.settings().state_dir().join("calibers");
        let rootfiles = |dir: &std::path::Path| -> usize {
            std::fs::read_dir(dir)
                .map(|d| {
                    d.flatten()
                        .filter(|e| e.file_name().to_string_lossy().ends_with(".rootfile.toml"))
                        .count()
                })
                .unwrap_or(0)
        };
        let before = rootfiles(&calibers);

        let res = svc
            .compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/starter-kit".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: None,
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .unwrap_or_else(|e| {
                panic!("a configuration-only package must compose, not refuse: {e}")
            });
        let v = text_of(&res);
        assert_eq!(v["runtime_only"], true, "{v}");
        assert_eq!(v["root_set"], false, "{v}");
        assert!(v["new_root"].is_null(), "no root exists to report: {v}");
        assert_eq!(v["installation"], true, "the on-chain root is zero: {v}");
        let message = v["message"].as_str().unwrap();
        assert!(
            message.contains("NO permission root was set")
                && message.contains("authorised for NOTHING"),
            "the plain sentence: {message}"
        );
        assert!(
            v["next"]
                .as_str()
                .unwrap()
                .contains("generate_onboarding_batch"),
            "the one owner batch comes from onboarding on a fresh Safe: {v}"
        );
        assert!(
            !v.to_string().contains("setAllowedInstrRoot("),
            "no root CALL anywhere in a configuration-only result: {v}"
        );
        // The declared requirement was probed — the starter kit's feed route
        // appears by its declared label, with a status from the chain.
        let probed = v["requirements"].as_array().unwrap();
        assert!(
            probed.iter().any(|r| r["requirement"]
                .as_str()
                .is_some_and(|l| l.starts_with("declared:dialectic/starter-kit"))),
            "the starter kit's declared configuration must be probed: {probed:?}"
        );
        assert_eq!(
            rootfiles(&calibers),
            before,
            "a configuration-only composition writes no rootfile"
        );
        rpc_task.abort();
    }

    /// A configuration-only first selection consumes its pending marker, as a rooted composition does; otherwise `latest_composed_root` hides every later rootfile and the reopened selection cannot finish.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_configuration_only_first_selection_consumes_its_pending_marker() {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = compose_ready_rpc(ZERO_ROOT).await;
        let seeded = unrooted_packages_service(dir.path()).await;
        let staged = stage_integrations(dir.path());
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("the free starter kit installs");
        let state = svc.settings().state_dir();
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::record(&state, "mainnet", &plan).unwrap();
        let marker = crate::onboard::setup_plan::pending_marker_path(&state, "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, serde_json::to_vec(&plan).unwrap()).unwrap();
        let v = text_of(
            &svc.compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/starter-kit".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: None,
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect("configuration-only composition"),
        );
        rpc_task.abort();
        assert_eq!(v["runtime_only"], true, "{v}");
        assert!(
            !marker.exists(),
            "the composition consumed its selection marker"
        );
    }

    /// Consuming the marker after a configuration-only composition must not resurface an older rootfile composed for packages the reopened selection never chose.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_configuration_only_reopen_never_resurfaces_an_older_root() {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let dir = tempfile::tempdir().unwrap();
        let (rpc_url, rpc_task) = compose_ready_rpc(ZERO_ROOT).await;
        let seeded = unrooted_packages_service(dir.path()).await;
        let staged = stage_integrations(dir.path());
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        let svc = Service::new(settings).await.unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("the free starter kit installs");
        let state = svc.settings().state_dir();
        // An older composition for a wider package set, hidden by a marker while the owner batch landed swap-only.
        let calibers = state.join("calibers");
        std::fs::create_dir_all(&calibers).unwrap();
        std::fs::write(
            calibers.join("demo-100.rootfile.toml"),
            std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/base_rootfile.toml"
            ))
            .unwrap(),
        )
        .unwrap();
        assert!(
            crate::onboard::latest_composed_root(&state, "demo")
                .await
                .is_some(),
            "non-vacuity: the older rootfile loads and is the latest without a marker"
        );
        // The reopened selection: Starter Kit alone.
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::record(&state, "mainnet", &plan).unwrap();
        let marker = crate::onboard::setup_plan::pending_marker_path(&state, "demo");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, serde_json::to_vec(&plan).unwrap()).unwrap();
        let v = text_of(
            &svc.compose_root(Parameters(ComposeRootArgs {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                machine: None,
                add_packages: Some(vec![ComposeAddPackage {
                    package_id: "dialectic/starter-kit".into(),
                    position_ids: None,
                }]),
                remove_position_ids: None,
                exclusion_reasons: None,
                keep_existing: None,
                accept_changed_existing: None,
                include_requirements: None,
                accept_inoperable: None,
                probe: None,
                probe_positions: None,
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
                module_cooldown_seconds: None,
            }))
            .await
            .expect("configuration-only composition"),
        );
        rpc_task.abort();
        assert_eq!(v["runtime_only"], true, "{v}");
        assert!(!marker.exists(), "the composition consumed its marker");
        // `generate_onboarding_batch` takes its setAllowedInstrRoot from
        // exactly these two readers.
        assert_eq!(
            crate::onboard::latest_composed_root(&state, "demo").await,
            None,
            "the older rootfile must not become the reopened Safe's first root"
        );
        assert_eq!(
            crate::onboard::latest_compose_attempt(&state, "demo"),
            crate::onboard::ComposeAttempt::ConfigurationOnly,
            "the last composition delivered no root, on purpose"
        );
    }

    /// A Safe with no root, Starter Kit installed, an older composed rootfile in place, then the confirmed selection `{starter-kit}`.
    async fn first_root_kit(
        dir: &std::path::Path,
    ) -> (
        Service,
        tokio::task::JoinHandle<()>,
        alloy::primitives::B256,
    ) {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let kit = first_root_kit_with_live_root(dir, ZERO_ROOT).await;
        // The wait between actions is chosen during setup.
        crate::setup::cooldowns::save(&kit.0.settings().state_dir(), 1, 120).unwrap();
        kit
    }

    async fn first_root_kit_with_live_root(
        dir: &std::path::Path,
        live_root: &'static str,
    ) -> (
        Service,
        tokio::task::JoinHandle<()>,
        alloy::primitives::B256,
    ) {
        let (rpc_url, rpc_task) = live_root_rpc(live_root).await;
        let seeded = unrooted_packages_service(dir).await;
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.fork.timeout_ms = 1_000;
        let svc = Service::new(settings).await.unwrap();
        svc.install_package(Parameters(InstallPackageArgs {
            machine: None,
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: None,
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .expect("the free starter kit installs");
        let state = svc.settings().state_dir();
        let calibers = state.join("calibers");
        std::fs::create_dir_all(&calibers).unwrap();
        std::fs::write(
            calibers.join("demo-100.rootfile.toml"),
            std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/base_rootfile.toml"
            ))
            .unwrap(),
        )
        .unwrap();
        let (_, root) = crate::onboard::latest_composed_root(&state, "demo")
            .await
            .expect("non-vacuity: the seeded rootfile is the latest composed root");
        // The owner's selection is confirmed afterwards, as
        // `record_quick_setup_inputs(setup_plan)` does: no marker is written.
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        crate::onboard::setup_plan::record(&state, "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&state, "mainnet").unwrap();
        (svc, rpc_task, root)
    }

    fn store_first_root_preimage(svc: &Service, root: alloy::primitives::B256, packages: &[&str]) {
        let doc = crate::compose::CaliberDoc {
            chain_id: 1,
            caliber_address: svc.settings().machines["demo"].safe.to_checksum(None),
            positions: packages
                .iter()
                .enumerate()
                .map(|(i, id)| crate::compose::CaliberPosition {
                    source: format!("package:{id}"),
                    also_from: Vec::new(),
                    instruction_key: "k".into(),
                    vars: Default::default(),
                    position_id: i.to_string(),
                    group_id: "1".into(),
                    description: String::new(),
                    position_tokens: vec![],
                    tags: vec![],
                })
                .collect(),
            package_config: Default::default(),
        };
        crate::compose::store_caliber(
            &svc.settings().state_dir(),
            "demo",
            &crate::compose::StoredCaliber {
                produced_root: format!("{root:?}"),
                integrations_ref: "test".into(),
                doc,
            },
        )
        .unwrap();
    }

    async fn generate_first_batch(svc: &Service) -> Result<CallToolResult, McpError> {
        svc.generate_onboarding_batch(Parameters(GenerateOnboardingBatchArgs {
            machine: Some("demo".into()),
            accept_suspect_routes: None,
            bridge_loss_cap_bps: None,
        }))
        .await
    }

    async fn first_batch_prerequisites(svc: &Service) -> serde_json::Value {
        let res = svc
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: Some("demo".into()),
                chain: Some("mainnet".into()),
            }))
            .await
            .unwrap();
        text_of(&res)["batch_prerequisites"].clone()
    }

    fn assert_first_root_refusal(e: &McpError) {
        let data = e.data.clone().unwrap_or_default();
        assert_eq!(data["code"], "first_root_outside_selection", "{e:?}");
        assert_eq!(data["next_action"]["tool"], "compose_root", "{e:?}");
        // The arguments parse as compose_root's own.
        serde_json::from_value::<super::ComposeRootArgs>(data["next_action"]["args"].clone())
            .unwrap_or_else(|e| panic!("next-step args do not parse: {e}"));
        // The step that works composes the confirmed selection, never "everything installed" again.
        assert_eq!(
            data["next_action"]["args"]["add_packages"],
            serde_json::json!([{"package_id": "dialectic/starter-kit"}]),
            "{e:?}"
        );
        assert!(
            !e.message.contains("compose_root"),
            "tool names stay out of the sentence"
        );
    }

    /// On the status read, a first root outside the selection is "not composed yet", so the wizard prepares again (composing the selection); it is not a selection the owner has to revisit.
    fn assert_first_root_not_composed(prereq: &serde_json::Value) {
        assert_eq!(prereq["composition_available"], false, "{prereq}");
        assert!(prereq["selection_error"].is_null(), "{prereq}");
    }

    /// Path 1: an "everything installed" composition made before the
    /// selection was confirmed must never become the first root.
    #[tokio::test]
    async fn an_everything_installed_root_never_becomes_the_first_root() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task, root) = first_root_kit(dir.path()).await;
        store_first_root_preimage(
            &svc,
            root,
            &["dialectic/starter-kit", "dialectic/usd-yield"],
        );
        let refused = generate_first_batch(&svc).await;
        let prereq = first_batch_prerequisites(&svc).await;
        rpc_task.abort();
        assert_first_root_refusal(&refused.expect_err("an unselected package in the first root"));
        assert_first_root_not_composed(&prereq);
    }

    /// Removing Orbit's Hyperliquid signer is a removal-only update and never waits on the module-wait question, even with waits of 0 and no choice recorded; any other update on the same Safe still asks.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_removal_only_update_never_waits_on_the_wait_question() {
        const LIVE_ROOT: &str =
            "0xe9dd84bd51dca3468376c3fb79a42e743778d0f065b231ce9cfff891c87b2a2c";
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task, root) = first_root_kit_with_live_root(dir.path(), LIVE_ROOT).await;
        assert_eq!(
            format!("{root:?}"),
            LIVE_ROOT,
            "the seeded rootfile is the live root"
        );
        let state = svc.settings().state_dir();
        let rootfile = state.join("calibers").join("demo-100.rootfile.toml");
        let mut settings = svc.settings();
        settings.machines.get_mut("demo").unwrap().rootfile =
            Some(crate::settings::RootfileSource::Local(rootfile.clone()));
        let svc = Service::new(settings).await.unwrap();
        assert_eq!(
            crate::setup::cooldowns::chosen_seconds(&state, "mainnet"),
            None
        );
        let args = || ComposeRootArgs {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            perp_market_revision: None,
            machine: Some("demo".into()),
            add_packages: Some(Vec::new()),
            remove_position_ids: Some(vec!["139413950872178327618780794029720272648".into()]),
            exclusion_reasons: None,
            keep_existing: Some(true),
            accept_changed_existing: None,
            include_requirements: Some(false),
            accept_inoperable: None,
            probe: Some(false),
            probe_positions: None,
            accept_suspect_routes: None,
            bridge_loss_cap_bps: None,
            module_cooldown_seconds: None,
        };
        let code = |r: &Result<CallToolResult, McpError>| match r {
            Err(e) => e.data.clone().unwrap_or_default()["code"].clone(),
            Ok(_) => serde_json::Value::Null,
        };
        // An ordinary update asks first (waits are 0, nothing chosen).
        let asked = svc
            .compose_root_inner(args(), None, Vec::new(), false)
            .await;
        assert_eq!(
            code(&asked),
            crate::setup::cooldowns::CHOICE_NEEDED,
            "{asked:?}"
        );
        // The removal flow is not stopped by the wait question.
        let removal = svc.compose_root_inner(args(), None, Vec::new(), true).await;
        rpc_task.abort();
        assert_ne!(
            code(&removal),
            crate::setup::cooldowns::CHOICE_NEEDED,
            "{removal:?}"
        );
        assert_ne!(
            code(&removal),
            crate::setup::cooldowns::UNREADABLE,
            "{removal:?}"
        );
        // It goes on past the wait check to the composition itself: in this
        // fixture, the next step is the stored-caliber check, which comes after
        // the wait check in compose_root.
        let reached = match &removal {
            Err(e) => e.message.contains("caliber"),
            Ok(_) => true,
        };
        assert!(reached, "{removal:?}");
    }

    /// The selection check guards the root the batch installs: with a live root already in place the batch installs none, so a missing rootfile setting alone never triggers the refusal.
    #[tokio::test]
    async fn the_first_root_check_runs_only_when_the_batch_installs_a_root() {
        const LIVE_ROOT: &str =
            "0x3d8a82f7add3827c5f05f038804020d1bedcc6e322ad0ee34a2bc34259eaf3e7";
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task, root) = first_root_kit_with_live_root(dir.path(), LIVE_ROOT).await;
        store_first_root_preimage(
            &svc,
            root,
            &["dialectic/starter-kit", "dialectic/usd-yield"],
        );
        let result = generate_first_batch(&svc).await;
        let prereq = first_batch_prerequisites(&svc).await;
        rpc_task.abort();
        if let Err(e) = &result {
            assert_ne!(
                e.data.clone().unwrap_or_default()["code"],
                "first_root_outside_selection",
                "no root is installed by this batch: {e:?}"
            );
        }
        assert!(
            prereq["selection_error"].is_null(),
            "no first root is being installed: {prereq}"
        );
    }

    /// Path 2: a root with no stored preimage cannot be checked, so it is refused.
    #[tokio::test]
    async fn a_first_root_without_its_preimage_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task, _) = first_root_kit(dir.path()).await;
        let refused = generate_first_batch(&svc).await;
        let prereq = first_batch_prerequisites(&svc).await;
        rpc_task.abort();
        assert_first_root_refusal(&refused.expect_err("no preimage to check"));
        assert_first_root_not_composed(&prereq);
    }

    /// The normal path still works: a root composed for exactly the
    /// confirmed selection passes the check.
    #[tokio::test]
    async fn a_first_root_composed_for_the_selection_passes() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task, root) = first_root_kit(dir.path()).await;
        store_first_root_preimage(&svc, root, &["dialectic/starter-kit"]);
        let result = generate_first_batch(&svc).await;
        let prereq = first_batch_prerequisites(&svc).await;
        rpc_task.abort();
        if let Err(e) = &result {
            assert_ne!(
                e.data.clone().unwrap_or_default()["code"],
                "first_root_outside_selection",
                "{e:?}"
            );
        }
        assert!(prereq["selection_error"].is_null(), "{prereq}");
        // The read-only build does not fork-simulate, so the batch itself
        // is visible: it still installs the root composed for the selection.
        #[cfg(not(feature = "write"))]
        assert!(
            text_of(&result.expect("the first batch for the selection"))
                .to_string()
                .contains("setAllowedInstrRoot(bytes32)"),
            "the selected root is still installed"
        );
    }

    /// Generate itself, after a configuration-only composition superseded an older rootfile, installs no root.
    #[cfg(not(feature = "write"))]
    #[tokio::test]
    async fn generate_after_a_configuration_only_reopen_installs_no_root() {
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task, _) = first_root_kit(dir.path()).await;
        crate::onboard::record_no_root_composition(
            &svc.settings().state_dir(),
            "demo",
            200,
            &["dialectic/starter-kit".to_string()],
        )
        .unwrap();
        let result = generate_first_batch(&svc).await;
        rpc_task.abort();
        let v = text_of(&result.expect("a rootless first batch"));
        assert!(
            !v.to_string().contains("setAllowedInstrRoot(bytes32)"),
            "no root call in the first batch: {v}"
        );
    }

    #[cfg(feature = "write")]
    pub(crate) async fn corridor_compose_kit(
        dir: &std::path::Path,
    ) -> (Service, tokio::task::JoinHandle<()>) {
        const ZERO_ROOT: &str =
            "0x0000000000000000000000000000000000000000000000000000000000000000";
        let (rpc_url, rpc_task) = compose_ready_rpc(ZERO_ROOT).await;
        let seeded = unrooted_packages_service(dir).await;
        let cat_path = dir.join("catalog.json");
        let mut catalog: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cat_path).unwrap()).unwrap();
        if let Some(arr) = catalog["packages"].as_array_mut() {
            arr.retain(|p| p["package_id"] != crate::onboard::corridor::BASIC_OPS);
            arr.push(paid_ops_manifest());
        }
        std::fs::write(&cat_path, catalog.to_string()).unwrap();
        let staged = stage_integrations(dir);
        let mut settings = seeded.settings();
        settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(rpc_url));
        settings.compose = Some(crate::settings::ComposeSection {
            integrations_dir: staged.display().to_string(),
            integrations_ref: crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
            integrations_repo: None,
        });
        settings.fork.timeout_ms = 1_000;
        let svc = Service::new(settings).await.unwrap();
        let demo = svc.settings().machines["demo"].safe;
        let second = svc.settings().machines["second"].safe;
        let _ =
            svc.inner
                .credentials
                .store("dialectic", "k-test", "http://127.0.0.1:1", 1, Some(demo));
        let _ = svc.inner.credentials.store(
            "dialectic",
            "k-test",
            "http://127.0.0.1:1",
            1,
            Some(second),
        );
        (svc, rpc_task)
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn corridor_composes_without_a_mandate() {
        use crate::onboard::corridor;
        use crate::onboard::quick_setup::QuickSetupState;

        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task) = corridor_compose_kit(dir.path()).await;
        assert!(
            svc.pipeline().mandates.active_global().is_none(),
            "this sitting has no mandate"
        );
        assert!(corridor::should_compose(
            Some("free"),
            QuickSetupState::ProposerSet,
            None,
            false,
            false
        ));
        // This synthetic manifest explicitly supports mainnet. The real Base-only
        // subscription rail is not a mainnet default; exercise explicit selection.
        let mut plan = crate::onboard::setup_plan::default_for_chain("mainnet").unwrap();
        plan.package_ids.push(corridor::BASIC_OPS.into());
        crate::onboard::setup_plan::record(&svc.settings().state_dir(), "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&svc.settings().state_dir(), "mainnet")
            .unwrap();
        // The corridor reloads real config. Persist this test's in-memory
        // fixture so the reload validates the same scopes/RPCs/packages.
        std::fs::write(
            svc.settings().config_path(),
            toml::to_string(&svc.settings()).unwrap(),
        )
        .unwrap();
        let corridor_out = svc
            .apply_north_star_corridor(
                "mainnet",
                &corridor_report(QuickSetupState::ProposerSet),
                &corridor_inputs("free"),
                Default::default(),
            )
            .await;
        rpc_task.abort();
        let composed = &corridor_out["composed"];
        assert_ne!(
            composed["skipped"], true,
            "first sitting must compose the corridor with no mandate: {composed}"
        );
        assert_eq!(
            composed["ok"], true,
            "corridor compose must write a root: {composed}"
        );
        let res = &composed["result"];
        let rootfile = res["reproducibility"]["rootfile_file"]
            .as_str()
            .unwrap_or("");
        assert!(
            !rootfile.is_empty() && std::path::Path::new(rootfile).is_file(),
            "corridor must leave a loadable rootfile: {composed}"
        );
    }

    /// Re-composing the active set on a rooted Safe answers settings-only (or nothing to sign) and binds no root update.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn recomposing_the_active_set_binds_no_root_update() {
        use crate::onboard::corridor;
        use crate::onboard::quick_setup::QuickSetupState;
        let dir = tempfile::tempdir().unwrap();
        let (svc, rpc_task) = corridor_compose_kit(dir.path()).await;
        // The wait between actions is chosen during setup.
        crate::setup::cooldowns::save(&svc.settings().state_dir(), 1, 120).unwrap();
        let mut plan = crate::onboard::setup_plan::default_for_chain("mainnet").unwrap();
        plan.package_ids.push(corridor::BASIC_OPS.into());
        crate::onboard::setup_plan::record(&svc.settings().state_dir(), "mainnet", &plan).unwrap();
        crate::onboard::setup_plan::mark_selection_recorded(&svc.settings().state_dir(), "mainnet")
            .unwrap();
        std::fs::write(
            svc.settings().config_path(),
            toml::to_string(&svc.settings()).unwrap(),
        )
        .unwrap();
        let first = svc
            .apply_north_star_corridor(
                "mainnet",
                &corridor_report(QuickSetupState::ProposerSet),
                &corridor_inputs("free"),
                Default::default(),
            )
            .await;
        rpc_task.abort();
        let res = &first["composed"]["result"];
        let rootfile = res["reproducibility"]["rootfile_file"]
            .as_str()
            .unwrap_or_else(|| panic!("{first}"))
            .to_string();
        let root: &'static str = Box::leak(
            res["root_diff"]["new_root"]
                .as_str()
                .unwrap()
                .to_string()
                .into_boxed_str(),
        );
        let (rpc_url, rpc_task) = compose_ready_rpc(root).await;
        let mut settings = svc.settings();
        settings.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::One(rpc_url.clone()),
        );
        // The stub connection, through an approved route.
        crate::connections_approved::record(&settings, "mainnet", &[rpc_url]).unwrap();
        settings.machines.get_mut("demo").unwrap().rootfile =
            Some(crate::settings::RootfileSource::Local(rootfile.into()));
        // This Orbit's file is the one it loaded: the auto-refresh must find nothing changed on disk.
        std::fs::write(settings.config_path(), toml::to_string(&settings).unwrap()).unwrap();
        let rooted = Service::new(settings).await.unwrap();
        // The first composition (above) bound the initial root; this one
        // must neither re-bind nor write a new rootfile.
        let binding = rooted
            .settings()
            .state_dir()
            .join("onboarding-finalization")
            .join(format!("{}.json", hex::encode("demo")));
        let calibers = rooted.settings().state_dir().join("calibers");
        let snapshot = || {
            let mut files: Vec<String> = std::fs::read_dir(&calibers)
                .map(|d| {
                    d.filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            files.sort();
            (std::fs::read(&binding).ok(), files)
        };
        let before = snapshot();
        let v = text_of(
            &rooted
                .compose_root(Parameters(ComposeRootArgs {
                    gas_top_up_revision: None,
                    erc20_allowlist_revision: None,
                    perp_market_revision: None,
                    machine: None,
                    add_packages: Some(
                        plan.package_ids
                            .iter()
                            .map(|id| ComposeAddPackage {
                                package_id: id.clone(),
                                position_ids: None,
                            })
                            .collect(),
                    ),
                    remove_position_ids: None,
                    exclusion_reasons: None,
                    keep_existing: None,
                    accept_changed_existing: None,
                    include_requirements: None,
                    accept_inoperable: None,
                    probe: Some(false),
                    probe_positions: None,
                    accept_suspect_routes: None,
                    bridge_loss_cap_bps: None,
                    module_cooldown_seconds: None,
                }))
                .await
                .expect("an unchanged root is an answer, not a refusal"),
        );
        rpc_task.abort();
        assert_eq!(v["root_unchanged"], true, "{v}");
        assert_eq!(snapshot(), before, "no root update was bound or written");
        assert!(!v.to_string().contains("setAllowedInstrRoot"), "{v}");
    }

    #[cfg(feature = "write")]
    #[tokio::test]
    async fn free_mainnet_corridor_does_not_install_base_subscription_rail() {
        use crate::onboard::corridor;
        use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState};
        use crate::onboard::runner::RunReport;
        use alloy::primitives::Address;

        let dir = tempfile::tempdir().unwrap();
        let svc = unrooted_packages_service(dir.path()).await;
        let safe: Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        let module: Address = "0x0000000000000000000000000000000000000002"
            .parse()
            .unwrap();
        let report = RunReport {
            chain: "mainnet".into(),
            reached: QuickSetupState::ProposerSet,
            lines: vec![],
            stopped: None,
            stopped_state: Some(QuickSetupState::ProposerSet),
            stop_kind: None,
            complete: false,
            safe: Some(safe),
            module: Some(module),
            deploy_block: None,
        };
        let inputs = QuickSetupInputs {
            signers: vec![safe],
            threshold: 1,
            tier: Some("free".into()),
            preset: None,
            balance_anchor: None,
            allow_debt: None,
        };
        // The corridor reloads real config. Persist this test's in-memory
        // fixture so the reload validates the same scopes/RPCs/packages.
        std::fs::write(
            svc.settings().config_path(),
            toml::to_string(&svc.settings()).unwrap(),
        )
        .unwrap();
        let corridor_out = svc
            .apply_north_star_corridor("mainnet", &report, &inputs, Default::default())
            .await;
        assert_ne!(
            corridor_out["composed"]["skipped"], true,
            "free first sitting also composes: {}",
            corridor_out["composed"]
        );
        let pkgs = corridor_out["packages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            pkgs.iter()
                .any(|p| p["package_id"] == corridor::STARTER_KIT)
                && !pkgs.iter().any(|p| p["package_id"] == corridor::BASIC_OPS),
            "mainnet installs Starter Kit without adding the Base billing rail: {pkgs:?}"
        );
    }

    /// A Safe whose installed packages declare no `async_actions` gets no `async_actions` key from get_onboarding_status (and makes no extra read).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn onboarding_status_has_no_async_actions_without_a_declaring_package() {
        let dir = tempfile::tempdir().unwrap();
        let svc = packages_service(dir.path()).await;
        let res = svc
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: Some("demo".into()),
                chain: None,
            }))
            .await
            .unwrap();
        let body = text_of(&res);
        assert!(body.get("async_actions").is_none(), "{body}");
    }

    /// A Safe whose governing package declares `async_actions`, with a local pending-collect record and a stub `eth_call` backend answering every call successfully (a determinate `ready`), carries that row in `get_onboarding_status`'s `body["async_actions"]`, reusing the `collect_service`/`stub_rpc` fixtures.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn onboarding_status_carries_async_actions_for_a_declaring_package() {
        let dir = tempfile::tempdir().unwrap();
        let rpc = crate::pending_collect::test_support::stub_rpc("ok").await;
        let svc = super::collect_service(dir.path(), rpc).await;
        let res = svc
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: Some("demo".into()),
                chain: None,
            }))
            .await
            .unwrap();
        let body = text_of(&res);
        let rows = body["async_actions"]["positions"]
            .as_array()
            .unwrap_or_else(|| panic!("expected a non-empty async_actions.positions: {body}"));
        assert_eq!(rows.len(), 1, "{body}");
        assert_eq!(rows[0]["state"], "ready", "{body}");
        let sentence = rows[0]["status_for_the_user"]
            .as_str()
            .unwrap_or_else(|| panic!("expected a status_for_the_user sentence: {body}"));
        assert!(
            sentence.starts_with("Your ") && sentence.ends_with("withdrawal is ready to collect."),
            "not one of the R7 sentences: {sentence}"
        );
    }

    // Package records changed by another process.
    mod v18p_330;
}

// ── module migration rails ──────────────────────────────────────────────

mod migration_tools {
    use super::*;

    fn text_of(res: &CallToolResult) -> serde_json::Value {
        let text = match &res.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            _ => panic!("expected text"),
        };
        serde_json::from_str(&text).unwrap()
    }

    fn pending_bridge_json() -> String {
        serde_json::to_string(&serde_json::json!({
            "bridge": "Across v4", "bridge_id": 1,
            "source_chain": "mainnet", "dest_chain": "base", "dest_chain_id": 8453,
            "input_token": "0x4200000000000000000000000000000000000006",
            "output_token": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "input_amount": "1000", "min_output_amount": "990", "output_amount": "995",
            "recipient": "0x5aFE00000000000000000000000000000000A001",
            "sent_unix": 1_800_000_000i64, "state": "sent",
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn generate_refuses_on_in_flight_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // Seed a non-terminal bridge op for the machine.
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "op-bridge-1".into(),
                machine: "demo".into(),
                kind: "bridge".into(),
                status: "pending".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some("0xabc".into()),
                detail_json: pending_bridge_json(),
                created_unix: 1_800_000_000,
                updated_unix: 1_800_000_000,
            })
            .unwrap();
        let err = svc
            .generate_migration(Parameters(GenerateMigrationArgs {
                machine: Some("demo".into()),
                new_module: "0x00000000000000000000000000000000000000AA".into(),
                new_root: None,
                mode: None,
                drop: None,
                allow_incomplete: None,
                carry_root: None,
                allow_unproven_root: None,
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("in flight"), "{err}");
        assert!(err.to_string().contains("settle"), "{err}");
    }

    #[tokio::test]
    async fn generate_requires_snapshot_and_distinct_module() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // Same module → refused before anything else.
        let err = svc
            .generate_migration(Parameters(GenerateMigrationArgs {
                machine: Some("demo".into()),
                new_module: "0x0000000000000000000000000000000000000002".into(),
                new_root: None,
                mode: None,
                drop: None,
                allow_incomplete: None,
                carry_root: None,
                allow_unproven_root: None,
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("CURRENT module"), "{err}");
        // No snapshot → actionable refusal naming export_module_state.
        let err = svc
            .generate_migration(Parameters(GenerateMigrationArgs {
                machine: Some("demo".into()),
                new_module: "0x00000000000000000000000000000000000000AA".into(),
                new_root: None,
                mode: None,
                drop: None,
                allow_incomplete: None,
                carry_root: None,
                allow_unproven_root: None,
            }))
            .await
            .unwrap_err();
        // This Service's migrations dir (under the fixture), not ~/.orbit.
        assert!(err.to_string().contains("export_module_state"), "{err}");
    }

    /// The tool result carries the batch JSON inline (the agent attaches it in chat; a local path is useless on a phone); pins that generate_migration's output shape includes batch_a inline.
    #[test]
    fn batch_json_is_inline_serializable() {
        let snap = crate::migrate::demo_snapshot("demo", 1);
        let st = crate::migrate::batch::NewModuleState {
            code_present: true,
            old_enabled: true,
            prev_module: crate::migrate::batch::sentinel(),
            ..Default::default()
        };
        let opts = crate::migrate::batch::GenerateOpts {
            new_root: None,
            carry_root: None,
            drop: vec![],
            allow_incomplete: true,
        };
        let mut reqs = crate::migrate::batch::FunctionalRequirements::default();
        reqs.tokens.insert(snap.scalars.accounting_currency);
        let plan = crate::migrate::batch::generate(
            &snap,
            "0x00000000000000000000000000000000000000AA"
                .parse()
                .unwrap(),
            &st,
            crate::migrate::batch::Mode::Staged,
            &opts,
            &reqs,
            1_000,
        )
        .unwrap();
        let v = serde_json::to_value(&plan.batch_a).unwrap();
        assert!(!v["transactions"].as_array().unwrap().is_empty());
        assert!(
            v["transactions"][0]["data"]
                .as_str()
                .unwrap()
                .starts_with("0x"),
            "full calldata inline — attachable without touching the filesystem"
        );
    }

    const NEW_MODULE: &str = "0x00000000000000000000000000000000000000AA";

    /// A mainnet endpoint where `NEW_MODULE` has code and names the fixture Safe as its `safe()`;
    /// `genuine` is what the measured factory and Orbit's provider answer for it.
    async fn mainnet_stub(genuine: bool) -> String {
        mainnet_stub_reading(genuine, genuine.then_some(true)).await
    }

    /// As [`mainnet_stub`], with what the Safe answers when asked whether the module is enabled
    /// (`None`: it doesn't answer).
    async fn mainnet_stub_reading(genuine: bool, enabled: Option<bool>) -> String {
        use crate::chain::module_factory::{
            IModuleFactory, IOrbitProvider, ModuleSource, ORBIT_PROVIDER,
        };
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let module: alloy::primitives::Address = NEW_MODULE.parse().unwrap();
        let safe: alloy::primitives::Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        let Some(ModuleSource::MakinaFactory { factory }) = ModuleSource::makina_for_chain(1)
        else {
            panic!("mainnet has a measured factory");
        };
        let stub = crate::onboard::rpc_stub_tests_support::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 1;
            st.code_from = Some((module, 0));
            st.calls.insert(
                (
                    factory,
                    IModuleFactory::isMakinaXModuleCall::new((module,)).abi_encode(),
                ),
                genuine.abi_encode(),
            );
            st.calls.insert(
                (
                    ORBIT_PROVIDER,
                    IOrbitProvider::isOrbitModuleCall::new((module,)).abi_encode(),
                ),
                false.abi_encode(),
            );
            st.calls.insert(
                (
                    module,
                    crate::chain::module::IMakinaXModule::safeCall::new(()).abi_encode(),
                ),
                safe.abi_encode(),
            );
            if let Some(enabled) = enabled {
                st.calls.insert(
                    (
                        safe,
                        crate::chain::module::ISafe::isModuleEnabledCall::new((module,))
                            .abi_encode(),
                    ),
                    enabled.abi_encode(),
                );
            }
        }
        crate::onboard::rpc_stub_tests_support::serve(stub).await
    }

    fn complete_args(apply_config: bool) -> Parameters<CompleteMigrationArgs> {
        Parameters(CompleteMigrationArgs {
            machine: Some("demo".into()),
            new_module: NEW_MODULE.into(),
            apply_config: Some(apply_config),
        })
    }

    /// After the config moves to the new module, the history read from the old one (keyed by
    /// machine name) is forgotten, with the deploy block found for it: otherwise the Stop for
    /// good list, which reads roles from that history, would miss roles set on the new module
    /// at blocks already read for the old one. Printing the edit only (apply_config=false)
    /// changes nothing, so the history stays.
    #[tokio::test]
    async fn complete_migration_forgets_the_old_modules_history() {
        use crate::indexer::event_sync::{checked_deploy_block, deploy_cache_key};
        for apply in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let svc = offline_service(dir.path()).await;
            let config = svc.settings().config_path();
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            std::fs::write(
                &config,
                "[safes.demo]\nmodule = \"0x0000000000000000000000000000000000000002\"\n",
            )
            .unwrap();
            {
                let g = svc.inner.indexer.lock().unwrap();
                g.set_checkpoint("demo", 54_000_000).unwrap();
                g.insert_event(&crate::indexer::store::EventRow {
                    machine: "demo".into(),
                    block: 53_000_000,
                    tx_hash: "0xaa".into(),
                    log_index: 0,
                    kind: "GuardianAdded".into(),
                    initiator: "external".into(),
                    payload_json: "{}".into(),
                    ts_unix: None,
                })
                .unwrap();
                g.set_flag(&deploy_cache_key("demo"), "48873937").unwrap();
                g.set_flag("deploy_block_checked:demo", "48873937").unwrap();
            }
            crate::onboard::reference_rpc::set_test_references(vec![mainnet_stub(true).await]);
            let v = text_of(&svc.complete_migration(complete_args(apply)).await.unwrap());
            assert_eq!(v["config"]["applied"], apply);

            let g = svc.inner.indexer.lock().unwrap();
            let guardians = g.role_events("demo", &[]).unwrap().len();
            if apply {
                assert_eq!(g.checkpoint("demo").unwrap(), None);
                assert_eq!(guardians, 0);
                assert_eq!(g.get_flag(&deploy_cache_key("demo")).unwrap(), None);
                assert_eq!(checked_deploy_block(&g, "demo"), None);
            } else {
                assert_eq!(g.checkpoint("demo").unwrap(), Some(54_000_000));
                assert_eq!(guardians, 1);
                assert_eq!(checked_deploy_block(&g, "demo"), Some(48_873_937));
            }
        }
    }

    /// A contract neither the factory nor the provider created for this Safe is never the module
    /// Orbit re-points to, and nothing is written; with no reference connection the answer is a
    /// wait, not a cutover.
    #[tokio::test]
    async fn complete_migration_refuses_a_module_that_is_not_this_wallets() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let config = svc.settings().config_path();

        // No reference connection answers: unchecked.
        let err = svc
            .complete_migration(complete_args(true))
            .await
            .unwrap_err();
        assert_eq!(err.message, crate::migrate::batch::NEW_MODULE_UNCHECKED);
        assert!(!config.exists(), "nothing written");

        crate::onboard::reference_rpc::set_test_references(vec![mainnet_stub(false).await]);
        for apply in [true, false] {
            let err = svc
                .complete_migration(complete_args(apply))
                .await
                .unwrap_err();
            assert_eq!(
                err.message,
                crate::migrate::batch::NEW_MODULE_NOT_THIS_WALLETS
            );
            assert_eq!(
                err.data.as_ref().unwrap()["code"],
                "new_module_not_this_wallets"
            );
        }
        assert!(!config.exists(), "nothing written");
        assert_eq!(
            format!("{:?}", svc.settings().machines["demo"].module),
            "0x0000000000000000000000000000000000000002"
        );
    }

    /// `generate_migration` hands the owner no enableModule batch for a contract that only looks
    /// like a module: it has code on the configured connection, but no source created it.
    #[tokio::test]
    async fn generate_refuses_a_module_that_is_not_this_wallets() {
        let dir = tempfile::tempdir().unwrap();
        let configured = mainnet_stub(false).await;
        let svc = offline_service_with(dir.path(), |s| {
            s.rpc_urls.insert(
                "mainnet".into(),
                crate::settings::Endpoints::One(configured.clone()),
            );
        })
        .await;
        let cfg = svc.settings().machines["demo"].clone();
        let mut snap = crate::migrate::demo_snapshot("demo", 1);
        snap.chain = "mainnet".into();
        snap.chain_id = 1;
        snap.module = cfg.module;
        snap.safe = cfg.safe;
        crate::migrate::persist(
            &crate::migrate::snapshot_dir_in(&svc.settings().state_dir()),
            &snap,
        )
        .unwrap();
        let args = || {
            Parameters(GenerateMigrationArgs {
                machine: Some("demo".into()),
                new_module: NEW_MODULE.into(),
                new_root: None,
                mode: None,
                drop: None,
                allow_incomplete: Some(true),
                carry_root: None,
                allow_unproven_root: None,
            })
        };
        let ours = [
            crate::migrate::batch::NEW_MODULE_NOT_THIS_WALLETS,
            crate::migrate::batch::NEW_MODULE_UNCHECKED,
            crate::migrate::batch::NEW_MODULE_NO_SOURCE,
        ];

        // No reference connection answers: a wait, and no batch.
        let err = svc.generate_migration(args()).await.unwrap_err();
        assert_eq!(err.message, crate::migrate::batch::NEW_MODULE_UNCHECKED);

        // The reference says no source created it.
        crate::onboard::reference_rpc::set_test_references(vec![mainnet_stub(false).await]);
        let err = svc.generate_migration(args()).await.unwrap_err();
        assert_eq!(
            err.message,
            crate::migrate::batch::NEW_MODULE_NOT_THIS_WALLETS
        );
        let files = crate::migrate::snapshot_dir_in(&svc.settings().state_dir());
        assert!(!files.join("demo-batch-a.json").exists(), "no batch file");

        // Non-vacuity: the same address, vouched for by the factory, gets past this check.
        crate::onboard::reference_rpc::set_test_references(vec![mainnet_stub(true).await]);
        match svc.generate_migration(args()).await {
            Ok(res) => assert!(text_of(&res)["batch_a"].is_object(), "a batch is returned"),
            Err(e) => assert!(!ours.contains(&e.message.as_ref()), "{e}"),
        }
    }

    #[tokio::test]
    async fn complete_migration_refuses_when_not_enabled_and_dead_rpc_warns() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // The reference connection vouches for the new module (the factory created it for this
        // Safe) and reads it as enabled; the configured connection is dead.
        crate::onboard::reference_rpc::set_test_references(vec![mainnet_stub(true).await]);
        // Dead RPC: enable state unverifiable → tool proceeds to the
        // config edit path, but with apply_config=false it only prints
        // the edit; verify the warning + manual-edit shape.
        let res = svc
            .complete_migration(Parameters(CompleteMigrationArgs {
                machine: Some("demo".into()),
                new_module: "0x00000000000000000000000000000000000000AA".into(),
                apply_config: Some(false),
            }))
            .await
            .unwrap();
        let v = text_of(&res);
        assert_eq!(v["config"]["applied"], false);
        assert!(
            v["config"]["edit_manually"]
                .as_str()
                .unwrap()
                .contains("[safes.demo]")
        );
        assert!(
            v["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| { w.as_str().unwrap().contains("could not verify") })
        );
        assert!(
            v["funds_note"]
                .as_str()
                .unwrap()
                .contains("Funds never move")
        );
        assert!(v["watchdog_note"].as_str().unwrap().contains("watchdog"));
    }

    /// With the configured connection dead and no reference reading the module as enabled,
    /// nothing confirms the Safe switched it on: the config is not re-pointed.
    #[tokio::test]
    async fn complete_migration_waits_when_nothing_reads_the_module_as_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        crate::onboard::reference_rpc::set_test_references(vec![
            mainnet_stub_reading(true, None).await,
        ]);
        let e = svc
            .complete_migration(Parameters(CompleteMigrationArgs {
                machine: Some("demo".into()),
                new_module: "0x00000000000000000000000000000000000000AA".into(),
                apply_config: Some(false),
            }))
            .await
            .expect_err("nothing read the module as enabled");
        assert_eq!(
            e.message.as_ref(),
            crate::migrate::batch::NEW_MODULE_UNCHECKED
        );
        assert_eq!(e.data.unwrap()["code"], "new_module_unchecked");
    }
}

/// `get_onboarding_status` carries Option 1 Quick Setup per chain, and a blank slate is answered rather than refused.
mod cc177_quick_setup_in_onboarding_status {
    use super::*;

    async fn call(svc: &Service, args: serde_json::Value) -> Result<serde_json::Value, McpError> {
        let args: OnboardingStatusArgs = serde_json::from_value(args).unwrap();
        let r = svc.get_onboarding_status(Parameters(args)).await?;
        let text = r.content[0].as_text().unwrap().text.clone();
        Ok(serde_json::from_str(&text).unwrap())
    }

    #[tokio::test]
    async fn paid_plan_is_always_on_status_and_is_not_first_sitting() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let v = call(&svc, serde_json::json!({ "chain": "mainnet" }))
            .await
            .unwrap();
        let p = &v["paid_plan"];
        assert_eq!(p["kind"], "upgrade");
        assert_eq!(p["not_part_of_first_sitting"], true);
        assert_eq!(p["confirmed"], false);
        assert_eq!(p["step"], "quote");
        assert!(
            p["resume_when"]
                .as_str()
                .unwrap()
                .contains("asks to upgrade"),
            "{}",
            p["resume_when"]
        );
        assert!(
            p["next"]
                .as_str()
                .unwrap()
                .contains("present_subscription_quote"),
            "{}",
            p["next"]
        );
    }

    /// The former refusal string, which now travels as `safe_note`, pinned as a full string: it tells an agent how to name a safe.
    const NO_SAFE: &str = "no safe specified and no default context set; pass `safe` (the arg is `safe`, not `machine`) or call set_context";

    /// The agent surface says who pays, in the rail's words: anchored on the tool, not the rail, so the surface's own rendering is what is exercised.
    #[tokio::test]
    async fn the_agent_surface_states_who_pays_for_the_credential() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let v = call(&svc, serde_json::json!({ "chain": "mainnet" }))
            .await
            .unwrap();

        // The machine's own token for an agent that branches rather than reads; `operator_pays` is this build's whole answer.
        assert_eq!(
            v["payment"]["payment_modes"],
            serde_json::json!(["operator_pays"]),
            "the agent surface does not carry `payment_modes`, so an agent cannot tell whose \
             wallet the credential comes out of: {v}"
        );

        // The sentence must be the rail's: compared against the producer rather than pinned as a literal, so a second wording cannot diverge.
        let expected = crate::onboard::rail::payment_line_for(crate::curator_mint::payment_modes())
            .expect("this build has a payment mode, so it has a sentence")
            .trim_end()
            .to_string();
        assert_eq!(
            v["payment"]["who_pays"],
            serde_json::json!(expected),
            "this surface words D6 for itself instead of rendering the rail's sentence: {v}"
        );

        // Non-vacuity: the equality holds for whatever the producer emits, so the property is checked too: the payer is the agent, and the reader is not addressed as the payer.
        let says = expected.to_lowercase();
        assert!(
            says.contains("the agent pays"),
            "the sentence does not say the agent pays: {expected}"
        );
        assert!(
            !says.contains("you pay") && !says.contains("your card"),
            "the sentence addresses the READER as the payer, which is what D6 denies: \
             {expected}"
        );
    }

    /// `offline_service` sets `default_context = true`, which the blank-slate cases must not have: same world, no context.
    async fn no_context_service(dir: &std::path::Path) -> Service {
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            rootfile = ROOTFILE_FIXTURE,
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.to_path_buf());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        super::assert_hermetic(&settings, dir);
        Service::new(settings).await.unwrap()
    }

    #[tokio::test]
    async fn no_safe_and_no_chain_answers_every_configured_chain_with_the_old_refusal_as_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let svc = no_context_service(dir.path()).await;
        let v = call(&svc, serde_json::json!({})).await.unwrap();
        assert!(v["safe"].is_null(), "{v}");
        assert_eq!(v["safe_note"], NO_SAFE);
        let chains: Vec<&String> = v["quick_setup"].as_object().unwrap().keys().collect();
        assert_eq!(chains, [&"mainnet".to_string()]);
        let pic = &v["quick_setup"]["mainnet"];
        assert_eq!(pic["reached"], "collect_inputs");
        assert_eq!(
            pic["stopped_because"],
            "collect_inputs is not done: no receipt for this step"
        );
        assert_eq!(
            pic["steps"].as_array().unwrap().len(),
            crate::onboard::quick_setup::QuickSetupState::ORDER.len(),
            "derived from ORDER rather than counted, so a state leaving the route moves \
             this with it instead of failing here"
        );
        assert!(
            v.get("quick_setup_note").is_none(),
            "chains ARE configured: {v}"
        );
    }

    #[tokio::test]
    async fn a_configured_safe_carries_its_own_chains_picture_additively() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let v = call(&svc, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        // The earlier keys are all still there …
        for k in ["safe", "stages", "ready", "disposition", "summary"] {
            assert!(v.get(k).is_some(), "missing pre-existing key `{k}`: {v}");
        }
        assert_eq!(v["safe"], "demo");
        // … plus the safe's chain, and only it.
        let chains: Vec<&String> = v["quick_setup"].as_object().unwrap().keys().collect();
        assert_eq!(chains, [&"mainnet".to_string()]);
    }

    #[tokio::test]
    async fn chain_alone_answers_that_chain_and_an_unknown_chain_is_refused_naming_the_configured_ones()
     {
        let dir = tempfile::tempdir().unwrap();
        let svc = no_context_service(dir.path()).await;
        let v = call(&svc, serde_json::json!({ "chain": "mainnet" }))
            .await
            .unwrap();
        assert!(v["safe"].is_null());
        let chains: Vec<&String> = v["quick_setup"].as_object().unwrap().keys().collect();
        assert_eq!(chains, [&"mainnet".to_string()]);
        let e = call(&svc, serde_json::json!({ "chain": "nope" }))
            .await
            .unwrap_err();
        assert_eq!(
            e.message,
            "unknown chain `nope`; configured under [rpc_urls]: mainnet"
        );
    }

    #[tokio::test]
    async fn a_receipt_in_this_kits_state_dir_is_seen_and_the_next_step_is_unknown_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // The store under the SERVICE's state dir (offline_service sets
        // settings.state_dir = dir), not the process-global one.
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        store
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        let v = call(&svc, serde_json::json!({ "chain": "mainnet" }))
            .await
            .unwrap();
        let pic = &v["quick_setup"]["mainnet"];
        assert_eq!(pic["steps"][0]["verdict"], "done");
        assert_eq!(pic["reached"], "collect_inputs");
        // offline_service configures NO signer → no operator → the named
        // reason, through step_verdict's own Unknown sentence.
        assert!(pic.get("operator").is_none(), "{pic}");
        assert_eq!(
            pic["stopped_because"],
            format!(
                "operator_ready is unknown: the chain could not be read, so whether this step \
                 already happened is unknown (NOT 'it did not'): {}",
                crate::onboarding_quick_setup::NO_OPERATOR
            )
        );
    }

    /// With an operator configured the chain IS asked, through
    /// `onboard::quick_setup::chain_says` — and against a dead RPC every
    /// chain-touching step carries THAT function's own `Unreadable` words,
    /// while the steps it deems not addressable are judged on receipts.
    /// (Write build only: the keystore wizard and the signer are.)
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn with_a_keystore_signer_the_chain_is_asked_and_a_dead_rpc_is_that_readers_own_words() {
        let dir = tempfile::tempdir().unwrap();
        // A real keystore + 0600 passphrase file, wired as [signer], so
        // Service::new derives an operator address.
        let ks_dir = dir.path().join("keys");
        let role = crate::keystore_wizard::parse_role(Some("operator")).unwrap();
        let (ks_path, operator) =
            crate::keystore_wizard::create(&ks_dir, role, "test-passphrase-8+").unwrap();
        let pass_file = ks_dir.join("operator.pass");
        crate::perms::write_private(&pass_file, b"test-passphrase-8+").unwrap();
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[signer]
type = "keystore"
path = "{ks}"
passphrase_file = "{pass}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
            ks = ks_path.display(),
            pass = pass_file.display(),
            rootfile = ROOTFILE_FIXTURE,
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        let svc = Service::new(settings).await.unwrap();

        let v = call(&svc, serde_json::json!({ "chain": "mainnet" }))
            .await
            .unwrap();
        let pic = &v["quick_setup"]["mainnet"];
        assert_eq!(pic["operator"], format!("{operator:?}"));
        let steps = pic["steps"].as_array().unwrap();
        // Not addressable per chain_says → judged on the (absent) receipt.
        assert_eq!(steps[0]["verdict"], "not_done");
        assert_eq!(steps[1]["state"], "operator_ready");
        // A balance the dead RPC couldn't read is couldn't-check, never "not done".
        assert_eq!(steps[1]["verdict"], "unknown");
        assert_eq!(
            steps[1]["detail"],
            crate::onboard::evidence::OPERATOR_GAS_UNCHECKED
        );
        // Chain-touching, dead RPC → chain_says's own Unreadable, verbatim
        // prefix (the transport error text after it varies by OS).
        assert_eq!(steps[2]["state"], "safe_deployed");
        assert_eq!(steps[2]["verdict"], "unknown");
        let detail = steps[2]["detail"].as_str().unwrap();
        assert!(
            detail.starts_with(
                "the chain could not be read, so whether this step already happened is \
                 unknown (NOT 'it did not'): could not read proxyCreationCode() from the Safe \
                 proxy factory: "
            ),
            "{detail}"
        );
        // Nothing in the picture is a guess of `Absent` on a chain-touching step.
        for s in steps {
            if s["irreversible"] == true {
                assert_eq!(s["verdict"], "unknown", "{s}");
            }
        }
        assert_eq!(pic["reached"], "collect_inputs");
    }
}

/// A chain that already has a Safe and a module is not offered quick setup, because quick setup deploys a new Safe and refuses on that chain.
/// A `not_needed` fact on the per-chain picture (rendered by `cli.rs::print_quick_setup`) replaces the offer and keeps the user's own receipt visible.
/// The keystore backup pair tests live in their own module with their own fixture.
#[cfg(feature = "write")]
mod r3_keystore_backup_delivery {
    use super::*;

    /// Minimal and fresh: `create_operator_keystore` reads only the state
    /// dir and the config path, so nothing about a Safe belongs here.
    async fn svc(dir: &std::path::Path) -> Service {
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.to_path_buf());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        super::assert_hermetic(&settings, dir);
        Service::new(settings).await.unwrap()
    }

    /// With a service manager running the watchdog, restart_watchdog answers plainly with code `supervised` and spawns nothing; a review that doesn't match refuses before anything is written.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn restart_watchdog_hands_over_to_a_supervisor() {
        let dir = tempfile::tempdir().unwrap();
        let s = svc(dir.path()).await;
        crate::watchdog_restart::register_supervised_for_test(
            dir.path(),
            Some("systemd:orbit-watchdog.service"),
        );
        let identity = crate::watchdog_settings::Identity {
            safe: "demo".into(),
            expected_safe: alloy::primitives::Address::repeat_byte(1),
            expected_chain_id: 1,
        };
        let err = s
            .restart_watchdog(Parameters(crate::watchdog_restart::RestartArgs {
                identity,
                expected_revision: "r".into(),
                expected_rpc_revision: "r".into(),
                expected_instance_id: "i".into(),
            }))
            .await
            .unwrap_err();
        let data = err.data.expect("typed");
        assert_eq!(data["code"], "supervised");
        assert_eq!(data["unit"], "orbit-watchdog.service");
        assert_eq!(data["retry"], false);
        assert_eq!(data["config_refreshed"], false);
        assert!(!dir.path().join("watchdog-runtime/watchdog.toml").exists());
        assert!(
            !dir.path()
                .join("watchdog-runtime/restart-request.json")
                .exists()
        );
    }

    /// Orbit's words become the agent's words: the `next` prose an agent paraphrases says "network connection", never "RPC"; every field meant for the user carries no RPC, tool name, CLI command, host path or bearer link.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn what_an_agent_relays_is_in_owner_words() {
        use crate::onboard::owner_words::{jargon, user_fields};
        let tools = Service::tool_names();
        let rpc = |t: &str| {
            jargon(t, &[])
                .into_iter()
                .filter(|w| w.starts_with("RPC"))
                .count()
        };
        let mut nexts: Vec<String> = vec![
            crate::onboard::rpc_choice::rpc_choice_next().into(),
            crate::onboard::rpc_choice::public_remaining_risk().into(),
            crate::onboard::linear::add_chain_rpc_next("base"),
            crate::onboard::surface::choose_chain_next(),
            crate::onboard::linear::keystore_next().into(),
            crate::onboard::surface::wizard_next().into(),
        ];
        for c in crate::kit_chain::SUPPORTED
            .iter()
            .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
        {
            nexts.push(crate::onboard::surface::existing_chain_next(c.key));
        }
        for n in crate::kit_chain::network_capabilities() {
            for k in ["note", "setup_requirements", "initial_setup_note"] {
                if let Some(t) = n[k].as_str() {
                    nexts.push(t.to_string());
                }
            }
        }
        let with_rpc: Vec<&String> = nexts.iter().filter(|t| rpc(t) > 0).collect();
        assert!(with_rpc.is_empty(), "say network connection: {with_rpc:#?}");

        let mut answers: Vec<serde_json::Value> = Vec::new();
        for role in ["operator", "guardian", "curator"] {
            let dir = tempfile::tempdir().unwrap();
            let s = svc(dir.path()).await;
            let r = s
                .create_operator_keystore(Parameters(super::write_tools::CreateKeystoreArgs {
                    role: Some(role.into()),
                }))
                .await
                .unwrap();
            answers.push(serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap());
            if role == "operator" {
                answers.push(crate::recovery::status(dir.path()));
                crate::onboard::surface::record(
                    dir.path(),
                    crate::onboard::surface::Surface::Wizard,
                )
                .unwrap();
                answers.push(crate::recovery::status(dir.path()));
                let st = s
                    .get_onboarding_status(Parameters(OnboardingStatusArgs {
                        detail: None,
                        machine: None,
                        chain: None,
                    }))
                    .await
                    .unwrap();
                answers.push(serde_json::from_str(&st.content[0].as_text().unwrap().text).unwrap());
                // A postponed backup's next is relayed too.
                answers.push(serde_json::json!({
                    "recovery_backup": crate::recovery::defer(dir.path()).unwrap()
                }));
            }
        }
        // The status before a surface is chosen (ask_first, summary, payment) and on the chat rail.
        for surface in [None, Some(crate::onboard::surface::Surface::Chat)] {
            let dir = tempfile::tempdir().unwrap();
            let s = svc(dir.path()).await;
            if let Some(surface) = surface {
                crate::onboard::surface::record(dir.path(), surface).unwrap();
            }
            let st = s
                .get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: None,
                    chain: None,
                }))
                .await
                .unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&st.content[0].as_text().unwrap().text).unwrap();
            answers.push(v);
        }
        answers.push(crate::onboard::surface::wizard_open_answer(Ok(())));
        answers.push(crate::onboard::surface::wizard_open_answer(Err("x".into())));
        answers.push(serde_json::json!({"first_swap": crate::onboard::driver_api::FirstSwap::Unavailable {
            why: "rpc: all quote adapters failed — kyber: error sending request for url (https://aggregator-api.kyberswap.com/x)".into()
        }.for_status()}));
        let mut offenders = Vec::new();
        for a in &answers {
            for (at, text) in user_fields(a) {
                let found = jargon(&text, &tools);
                if !found.is_empty() {
                    offenders.push(format!("{at}: {found:?} in {text}"));
                }
            }
        }
        assert!(offenders.is_empty(), "{offenders:#?}");
        let first_swap_why = answers.last().unwrap()["first_swap"]["why"]
            .as_str()
            .unwrap();
        assert!(jargon(first_swap_why, &tools).is_empty() && !first_swap_why.contains("http"));
    }

    /// With the wizard chosen, key creation does not send the agent down the chat path (terminal backup, network endpoint); it hands over to the wizard and waits.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn key_creation_follows_the_chosen_wizard() {
        let dir = tempfile::tempdir().unwrap();
        crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Wizard)
            .unwrap();
        let svc = svc(dir.path()).await;
        let res = svc
            .create_operator_keystore(Parameters(super::write_tools::CreateKeystoreArgs {
                role: None,
            }))
            .await
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
        let next = v["next"].as_str().unwrap();
        assert!(next.contains("open_owner_wizard"), "{next}");
        for chat_path in ["recovery-export", "record_rpc_profile", "terminal"] {
            assert!(!next.contains(chat_path), "{chat_path}: {next}");
        }
        // The status keeps the wizard hand-over while the backup is unsaved:
        // the setup page asks for it, not the agent.
        let st: serde_json::Value = serde_json::from_str(
            &svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await
            .unwrap()
            .content[0]
                .as_text()
                .unwrap()
                .text,
        )
        .unwrap();
        let status_next = st["next"].as_str().unwrap_or_default();
        assert!(status_next.contains("open_owner_wizard"), "{st}");
        assert!(!status_next.contains("recovery-export"), "{st}");
    }

    /// The user gets a backup on both paths, and neither creation response carries it: the tool and the owner page both get a pointer, and the pair reaches the user through the recovery route on a click.
    /// The agent half asserts the absence of the actual secret, read off disk and searched for in the whole rendered response, not of a field name.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn no_creation_response_carries_the_secret_and_the_backup_still_does() {
        for role in ["operator", "guardian", "curator"] {
            // ---- THE AGENT PATH: the MCP tool. Pointer, never the secret.
            let dir = tempfile::tempdir().unwrap();
            // Named apart from the `svc()` helper: a local `svc` shadows
            // it, and the console leg below still has to call it.
            let agent_svc = svc(dir.path()).await;
            let res = agent_svc
                .create_operator_keystore(Parameters(super::write_tools::CreateKeystoreArgs {
                    role: Some(role.into()),
                }))
                .await
                .unwrap_or_else(|e| panic!("{role}: {e}"));
            let text = match &res.content[0].raw {
                rmcp::model::RawContent::Text(t) => t.text.clone(),
                _ => panic!("expected text"),
            };
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();

            assert!(
                v.get("passphrase_file").is_none()
                    && v["guardian"].get("passphrase_file").is_none(),
                "{role}: #7: the response must not point the agent at the passphrase file: {v}"
            );
            let pf = dir
                .path()
                .join(format!("keystore/{role}.pass"))
                .display()
                .to_string();
            // No path under the state dir's keystore/ reaches the agent, for any role (keystore files and the directory itself).
            let ks_dir = dir.path().join("keystore").display().to_string();
            assert!(
                !text.contains(&ks_dir),
                "{role}: #7: the response names a path under keystore/: {text}"
            );
            // No text in the response names the file either, for any role.
            assert!(
                !text.contains(&pf)
                    && !text.contains("passphrase_file")
                    && !text.contains(".pass\""),
                "{role}: #7: the response names the passphrase file: {text}"
            );
            let on_disk = std::fs::read_to_string(&pf)
                .unwrap_or_else(|e| panic!("{role}: passphrase file {pf}: {e}"));
            let secret = on_disk.trim();
            // POSITIVE CONTROL. A blank passphrase would make the
            // `!contains` below pass while proving nothing.
            assert_eq!(
                secret.len(),
                48,
                "{role}: the passphrase on disk is not a real one, so the leak check below \
                 would be vacuous: {secret:?}"
            );
            assert!(
                !text.contains(secret),
                "{role}: THE TOOL'S RESPONSE CARRIES THE PASSPHRASE. An agent reads this, so \
                 it reaches the transcript and everything derived from it. 0a (iii) is that \
                 the tool does not hand the agent the secret: {text}"
            );
            if role == "operator" {
                let gks = dir.path().join("keystore/guardian.json");
                assert!(
                    gks.exists(),
                    "creating the operator must also create the guardian keystore so \
                     addGuardian can ride the batch: {gks:?}"
                );
                assert!(
                    v["guardian"]["address"].as_str().is_some(),
                    "the operator response names the companion guardian: {v}"
                );
                // DIA-3421: kept on this computer by default, and the answer says so.
                assert_eq!(v["guardian"]["status"], "created", "{v}");
                assert_eq!(v["guardian"]["kept_on"], "this_computer", "{v}");
                let gpass = std::fs::read_to_string(dir.path().join("keystore/guardian.pass"))
                    .expect("guardian passphrase file");
                assert!(
                    !text.contains(gpass.trim()),
                    "the companion guardian passphrase must not reach the agent: {text}"
                );
            }
            // The pointer must point somewhere, or the user is told a backup exists and never finds it.
            let b = &v["backup"];
            // What reaches the user names no host path, and the agent is not pointed at the passphrase file either.
            assert!(v.get("passphrase_file").is_none());
            let tell = b["tell_the_user"].as_str().unwrap_or_default();
            for field in [&b["where_the_user_collects_it"], &b["tell_the_user"]] {
                let text = field.as_str().unwrap_or_default();
                assert!(!text.is_empty(), "{role}: {b}");
                for technical in [pf.as_str(), "/", "0600", "orbit-mcp", "RPC"] {
                    assert!(!text.contains(technical), "{role}: `{technical}` in {text}");
                }
            }
            if matches!(role, "operator" | "guardian") {
                let recovery = &v["recovery_backup"];
                assert_eq!(recovery["required"], true);
                assert_eq!(recovery["saved_by_user"], false);
                // In chat the backup is asked once setup is done; key creation says so in owner words instead of asking now.
                assert_eq!(recovery["blocks_setup"], false);
                assert!(
                    tell.contains("Once setup is done") && tell.contains("password manager"),
                    "{role}: key creation must say when the backup is asked, in owner words: {b}"
                );
            } else {
                assert!(
                    tell.contains("password manager"),
                    "{role}: the user must be told to save the key pair: {b}"
                );
            }
            // The role appears in the sentence relayed verbatim.
            assert!(
                tell.contains(&format!("Your {role} key")),
                "{role}: the sentence an agent relays verbatim does not name the key it \
                 made: {tell}"
            );
            if role != "operator" {
                assert!(
                    !tell.contains("Your operator key"),
                    "{role}: a {role} create tells the user their OPERATOR key was made: \
                     {tell}"
                );
            }

            // ---- THE USER PATH: the owner-page console route. Creating the wallet does not hand the pair to the browser;
            // the page fetches it only when a person clicks Copy or Download, through the recovery route (RecoveryBackup.tsx).
            // Asserted by the actual secret, read off disk, searched for in the whole response. A fresh dir, because provisioning refuses to clobber a live key.
            let dir2 = tempfile::tempdir().unwrap();
            let console_svc = svc(dir2.path()).await;
            let out = crate::owner::console::console_dispatch(
                &console_svc,
                crate::owner::console::ConsoleAction::CreateKeystore,
                serde_json::json!({ "role": role }),
            )
            .await;
            let crate::owner::console::ConsoleOutcome::Ok(v2) = out else {
                panic!("{role} (console): {out:?}")
            };
            let text2 = v2.to_string();
            let pass =
                std::fs::read_to_string(dir2.path().join(format!("keystore/{role}.pass"))).unwrap();
            let pass = pass.trim();
            assert_eq!(pass.len(), 48, "{role}: not a real passphrase");
            assert!(
                !text2.contains(pass),
                "{role}: the creation response carries the passphrase to the browser before \
                 any Copy or Download click"
            );
            let keystore =
                std::fs::read_to_string(dir2.path().join(format!("keystore/{role}.json"))).unwrap();
            let ciphertext = serde_json::from_str::<serde_json::Value>(&keystore).unwrap()
                ["crypto"]["ciphertext"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(
                !text2.contains(&ciphertext),
                "{role}: the creation response carries the keystore document to the browser"
            );
            // The backup still works: the explicit recovery download (the
            // Copy/Download path) carries the exact pair for the agent's keys.
            if matches!(role, "operator" | "guardian") {
                let (_, bundle) = crate::recovery::download(dir2.path())
                    .unwrap_or_else(|e| panic!("{role}: recovery download: {e}"));
                let bundle = String::from_utf8(bundle).unwrap();
                assert!(
                    bundle.contains(pass),
                    "{role}: the backup lost its passphrase"
                );
                assert!(
                    bundle.contains(&ciphertext),
                    "{role}: the backup lost its keystore"
                );
            }
        }

        // The description says the secret stays hidden (it now does) and does not promise the pair.
        let d = Service::tool_descriptor("create_operator_keystore").expect("tool exists");
        let desc = d.description.clone().unwrap_or_default().to_string();
        for stale in ["RETURNS THE BACKUP PAIR", "Show both to the user"] {
            assert!(
                !desc.contains(stale),
                "the description still promises the pair while the response now carries a \
                 pointer — a tool that documents delivery it does not perform is worse than \
                 either choice made cleanly: {desc}"
            );
        }
        assert!(
            desc.contains("local file metadata") && desc.contains("recovery_backup.next"),
            "the description must name metadata and the supported delivery guidance: \
             {desc}"
        );
        assert!(
            desc.contains("NEVER secrets")
                && desc.contains("Do not read passphrase files or post keys in chat"),
            "the description must preserve the agent's secret-handling boundary: {desc}"
        );
    }
}

mod cc177_a_complete_chain_is_not_offered_quick_setup {
    use super::*;

    /// Build a Service whose one machine is exactly the route under test, fresh per route.
    async fn service_for(dir: &std::path::Path, safe: &str, module: &str) -> Service {
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "{safe}"
module = "{module}"
rootfile = "local:{rootfile}"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            rootfile = ROOTFILE_FIXTURE,
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.to_path_buf());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        super::assert_hermetic(&settings, dir);
        Service::new(settings).await.unwrap()
    }

    const REAL_SAFE: &str = "0x0000000000000000000000000000000000000001";
    const REAL_MODULE: &str = "0x0000000000000000000000000000000000000002";
    const ZERO: &str = "0x0000000000000000000000000000000000000000";

    /// Through the tool, not `onboarding_status_for`: the per-chain pictures are assembled in `get_onboarding_status` and do not exist on the `OnboardingStatus` struct.
    async fn picture(svc: &Service) -> serde_json::Value {
        let r = svc
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("mainnet".into()),
            }))
            .await
            .expect("status");
        let text = r.content[0].as_text().unwrap().text.clone();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        v["quick_setup"]["mainnet"].clone()
    }

    /// Safe and module both configured: no offer, and the reason is stated as a fact rather than a warning (a second Safe on one chain is an intended use).
    #[tokio::test]
    async fn a_chain_with_a_safe_and_module_states_the_fact_instead_of_offering() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service_for(dir.path(), REAL_SAFE, REAL_MODULE).await;
        let pic = picture(&svc).await;

        let why = pic["not_needed"].as_str().unwrap_or_else(|| {
            panic!("a complete chain must say why quick setup is not a step: {pic}")
        });
        assert!(why.contains("already has a Safe and module"), "{why}");
        assert!(why.contains("[safes.demo]"), "names the block: {why}");
        assert!(
            why.contains("NEW Safe"),
            "says what quick setup does: {why}"
        );
        assert!(
            !why.contains('?'),
            "facts, not a challenge — Ale declined the refusal: {why}"
        );
    }

    /// Control: a blank slate is still offered quick setup.
    #[tokio::test]
    async fn a_blank_slate_is_still_offered_quick_setup() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service_for(dir.path(), ZERO, ZERO).await;
        let pic = picture(&svc).await;
        assert!(
            pic["not_needed"].is_null(),
            "a placeholder machine is the blank slate — quick setup is exactly its path: {pic}"
        );
        assert!(pic["next"]["next_action"].is_string(), "{pic}");
    }

    /// A Safe with no module still gets the offer: `deploys_a_new_safe_line` fires on any configured Safe regardless of module, while this suppression needs both, so the HaveSafe route is still offered quick setup and refused by it.
    #[tokio::test]
    async fn a_safe_with_no_module_is_still_offered_and_that_is_finding_a_not_this_item() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service_for(dir.path(), REAL_SAFE, ZERO).await;
        let pic = picture(&svc).await;
        assert!(
            pic["not_needed"].is_null(),
            "the predicate requires a module; a Safe alone must not suppress: {pic}"
        );
    }

    /// A complete chain drops the offer, never the user's own receipt: `record_quick_setup_inputs` writes it and this surface is where they read it back.
    #[tokio::test]
    async fn a_complete_chain_still_shows_a_receipt_the_user_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service_for(dir.path(), REAL_SAFE, REAL_MODULE).await;
        svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
            setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
            setup_plan: None,
            chain: "mainnet".into(),
            signers: vec![REAL_SAFE.into()],
            threshold: 1,
            tier: None,
            preset: None,
            balance_anchor: None,
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        }))
        .await
        .expect("the receipt is written on a chain that already has a Safe");

        let pic = picture(&svc).await;
        // Ordered so the failure names the cause: `null` here means the user's own record went with the entry.
        assert!(
            !pic.is_null(),
            "the chain's picture was dropped, so the receipt the user just wrote is \
             invisible — the OFFER must go, never the record"
        );
        assert_eq!(
            pic["steps"][0]["verdict"], "done",
            "the receipt the user just wrote must still be visible: {pic}"
        );
        assert!(
            pic["not_needed"].is_string(),
            "still a complete chain: {pic}"
        );
    }
}

/// `list_executions`: the execution ledger with its verdict and review joined.
mod cc177_list_executions {
    use super::*;
    use crate::indexer::{ExecutionRow, PendingConfirmation};

    async fn call(svc: &Service, args: serde_json::Value) -> Result<serde_json::Value, McpError> {
        let args: ListExecutionsArgs = serde_json::from_value(args).unwrap();
        let r = svc.list_executions(Parameters(args)).await?;
        let text = r.content[0].as_text().unwrap().text.clone();
        Ok(serde_json::from_str(&text).unwrap())
    }

    fn exec(key: &str, ts: i64, policy: Option<&str>) -> ExecutionRow {
        ExecutionRow {
            idempotency_key: key.into(),
            machine: "demo".into(),
            initiator: "agent".into(),
            sim_receipt_id: format!("sim-{key}"),
            tx_hash: Some(format!("0x{key}")),
            status: "success".into(),
            gas_used: Some(21_000),
            block: Some(7),
            decoded_events_json: "[]".into(),
            result_json: "{\"ok\":true}".into(),
            ts_unix: ts,
            policy_json: policy.map(String::from),
        }
    }

    #[tokio::test]
    async fn newest_first_with_the_verdict_the_receipt_id_and_the_review_joined_by_pending_id() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let now = chrono::Utc::now().timestamp();
        {
            let ix = svc.inner.indexer.lock().unwrap();
            ix.insert_execution(&exec(
                "plain",
                now - 100,
                Some("{\"verdict\":\"allowed\",\"rule\":\"per_tx\"}"),
            ))
            .unwrap();
            // A reviewed action: the execution's key IS the pending id.
            ix.insert_pending(&PendingConfirmation {
                id: "rev-1".into(),
                machine: "demo".into(),
                call_spec_json: "{}".into(),
                summary_json: "{}".into(),
                sim_json: "{}".into(),
                reason: "above per_tx threshold".into(),
                initiator: "agent".into(),
                created_unix: now - 60,
                expires_unix: now + 3600,
                status: "approved".into(),
                result_json: None,
                mode: "explicit_approval".into(),
                resolve_after: None,
                target: "dev".into(),
            })
            .unwrap();
            ix.insert_execution(&exec("rev-1", now - 50, None)).unwrap();
        }
        let v = call(&svc, serde_json::json!({ "since": "0" }))
            .await
            .unwrap();
        assert_eq!(v["count"], 2);
        assert_eq!(v["safe_filter"], serde_json::Value::Null);
        let ex = v["executions"].as_array().unwrap();
        assert_eq!(ex[0]["idempotency_key"], "rev-1", "newest first");
        assert_eq!(ex[0]["review"]["pending_id"], "rev-1");
        assert_eq!(ex[0]["review"]["status"], "approved");
        assert_eq!(ex[0]["review"]["mode"], "explicit_approval");
        assert_eq!(ex[0]["review"]["reason"], "above per_tx threshold");
        assert!(ex[0]["mandate_verdict"].is_null());
        assert_eq!(
            ex[0]["mandate_verdict_note"],
            "legacy row: no policy verdict was recorded at execution time"
        );
        assert_eq!(ex[1]["idempotency_key"], "plain");
        assert!(ex[1]["review"].is_null(), "no review for a plain execution");
        assert_eq!(ex[1]["mandate_verdict"]["verdict"], "allowed");
        assert!(ex[1]["mandate_verdict_note"].is_null());
        assert_eq!(ex[1]["sim_receipt_id"], "sim-plain");
        assert_eq!(ex[1]["result"]["ok"], true);
        // Filtered to another safe: an explicit empty ledger, not an error.
        let v = call(&svc, serde_json::json!({ "safe": "other", "since": "0" }))
            .await
            .unwrap();
        assert_eq!(v["count"], 0);
        assert_eq!(v["safe_filter"], "other");
    }

    /// A sent dex move is rechecked on the Safe's Hyperliquid ledger through a stubbed Info
    /// endpoint: confirmed once the ledger shows the move, whatever the venues' values say.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_pending_dex_move_is_confirmed_from_the_ledger() {
        use crate::pipeline::core_perp::{INFO_LOCK, TEST_INFO};
        let _info = INFO_LOCK.lock().await;
        let safe = format!("{:#x}", alloy::primitives::Address::with_last_byte(1));
        let now = chrono::Utc::now().timestamp();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let record = seen.clone();
        let user = safe.clone();
        let app = axum::Router::new().route(
            "/info",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let record = record.clone();
                let user = user.clone();
                async move {
                    record.lock().unwrap().push(body.clone());
                    axum::Json(match body["type"].as_str() {
                        Some("perpDexs") => serde_json::json!([null, {"name": "xyz"}]),
                        Some("userNonFundingLedgerUpdates") => serde_json::json!([
                            {"time": (now + 2) * 1000, "hash": format!("0x{:064x}", 7), "delta": {
                                "type": "send", "user": user, "destination": user,
                                "sourceDex": "", "destinationDex": "xyz", "token": "USDC",
                                "amount": "5.0", "usdcValue": "5.0", "fee": "0.0",
                                "nativeTokenFee": "0.0", "nonce": 1, "feeToken": ""}}
                        ]),
                        _ => serde_json::json!({"error": "unexpected"}),
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/info", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let sent = serde_json::json!({"core_transfer": {
            "kind": "dex_move",
            "source_dex": 0,
            "destination_dex": 1,
            "execution": "evm_confirmed_core_pending",
            "status_line": crate::pipeline::core_transfer::NOT_CONFIRMED_YET_LINE,
            "activity_detail": "HyperEVM confirmed · HyperCore pending",
            "amount_usdc": "5",
        }});
        {
            let ix = svc.inner.indexer.lock().unwrap();
            let mut row = exec("move", now, None);
            row.result_json = sent.to_string();
            ix.insert_execution(&row).unwrap();
        }
        *TEST_INFO.lock().unwrap() = Some(endpoint.clone());
        let landed = call(&svc, serde_json::json!({ "since": "0" })).await;
        // Unreachable ledger: pending, said so.
        *TEST_INFO.lock().unwrap() = Some("http://127.0.0.1:1/info".into());
        let unreadable = call(&svc, serde_json::json!({ "since": "0" })).await;
        *TEST_INFO.lock().unwrap() = None;
        server.abort();

        let landed = landed.unwrap();
        let row = &landed["executions"][0];
        let current = &row["result"]["core_transfer"]["current"];
        assert_eq!(current["execution"], "core_executed", "{row}");
        assert_eq!(
            current["status_line"],
            "Moved 5 USDC in your Hyperliquid account to the xyz markets."
        );
        assert_eq!(
            row["activity"]["detail"],
            "HyperEVM confirmed · HyperCore executed"
        );
        let bodies = seen.lock().unwrap().clone();
        let ledger: Vec<_> = bodies
            .iter()
            .filter(|b| b["type"] == "userNonFundingLedgerUpdates")
            .collect();
        assert_eq!(ledger.len(), 1, "{bodies:?}");
        assert_eq!(ledger[0]["user"], safe);
        // The read starts the margin before the recorded send time and runs to now.
        assert_eq!(
            ledger[0]["startTime"].as_u64(),
            Some(crate::pipeline::core_transfer::dex_move_ledger_start_ms(
                now
            ))
        );
        assert!(
            !bodies.iter().any(|b| b["type"] == "clearinghouseState"),
            "balances are never read for the verdict: {bodies:?}"
        );
        let unreadable = unreadable.unwrap();
        let current = &unreadable["executions"][0]["result"]["core_transfer"]["current"];
        assert_eq!(current["execution"], "evm_confirmed_core_pending");
        assert_eq!(
            current["activity_detail"],
            "HyperEVM confirmed · HyperCore pending (Core unreadable just now)"
        );
    }
}

/// `run_quick_setup` and `propose_onboarding_batch` — the refusal paths a
/// fixture can reach without a chain, a signer, or the tx-service; each
/// refusal names the fact and spends nothing. The success paths are the
/// fork rehearsal (they sign and broadcast / POST).
#[cfg(feature = "write")]
mod run_and_propose {
    use super::*;
    use crate::tools::write_tools::{ProposeOnboardingBatchArgs, RunQuickSetupArgs};

    #[tokio::test]
    async fn run_quick_setup_refuses_before_touching_anything() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| s.machines.clear()).await;
        // Unconfigured chain, no rpc.
        let e = svc
            .run_quick_setup(Parameters(RunQuickSetupArgs {
                setup_scope: None,
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                chain: "nowhere".into(),
                rpc: None,
                owner_started: None,
            }))
            .await
            .unwrap_err();
        assert!(
            e.message.contains("not configured under [rpc_urls]"),
            "{}",
            e.message
        );
        // Configured chain, no inputs of record.
        let e = svc
            .run_quick_setup(Parameters(RunQuickSetupArgs {
                setup_scope: None,
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                chain: "mainnet".into(),
                rpc: None,
                owner_started: None,
            }))
            .await
            .unwrap_err();
        assert!(
            e.message.contains("no inputs are recorded"),
            "{}",
            e.message
        );
        // Inputs recorded, no signer: refused naming the keystore step. The
        // mainnet setup began before the Base-only boundary, so it resumes.
        crate::onboard::surface::record_chain(dir.path(), "mainnet").unwrap();
        crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
            setup_scope: None,
            setup_plan: None,
            chain: "mainnet".into(),
            signers: vec!["0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266".into()],
            threshold: 1,
            tier: None,
            preset: None,
            balance_anchor: None,
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        }))
        .await
        .unwrap();
        let e = svc
            .run_quick_setup(Parameters(RunQuickSetupArgs {
                setup_scope: None,
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                perp_market_revision: None,
                chain: "mainnet".into(),
                rpc: None,
                owner_started: None,
            }))
            .await
            .unwrap_err();
        assert!(e.message.contains("no operator signer"), "{}", e.message);
        // Nothing was written to the receipts beyond collect_inputs.
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        for st in crate::onboard::quick_setup::QuickSetupState::ORDER {
            if st == crate::onboard::quick_setup::QuickSetupState::CollectInputs {
                continue;
            }
            assert!(
                store.get("mainnet", st).unwrap().is_none(),
                "{st:?} receipt appeared"
            );
        }
    }

    #[tokio::test]
    async fn propose_onboarding_batch_refuses_without_a_signer_before_any_network() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // This asserts about the safe-service path; owner export is the chain default, and on that route `propose_onboarding_batch` refuses with "download the generated batch" before a signer is relevant.
        let plan = crate::onboard::setup_plan::SetupPlan {
            package_ids: crate::onboard::setup_plan::default_for_chain("mainnet")
                .unwrap()
                .package_ids,
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::SafeService,
        };
        crate::onboard::setup_plan::record(&svc.settings().state_dir(), "mainnet", &plan).unwrap();
        let e = svc
            .propose_onboarding_batch(Parameters(ProposeOnboardingBatchArgs {
                machine: Some("demo".into()),
            }))
            .await
            .unwrap_err();
        // The reviewed batch is resolved before the signer is asked for; with nothing reviewed yet the refusal names the generate step, still before any network.
        assert!(
            e.message.contains("generate_onboarding_batch"),
            "{}",
            e.message
        );
        let e = svc
            .propose_onboarding_batch(Parameters(ProposeOnboardingBatchArgs {
                machine: Some("no-such-safe".into()),
            }))
            .await
            .unwrap_err();
        assert!(!e.message.is_empty());
    }

    fn qs_args(chain: &str) -> RunQuickSetupArgs {
        RunQuickSetupArgs {
            setup_scope: None,
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            perp_market_revision: None,
            chain: chain.into(),
            rpc: None,
            owner_started: Some(true),
        }
    }

    fn body(r: rmcp::model::CallToolResult) -> serde_json::Value {
        r.content
            .iter()
            .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
            .unwrap()
    }

    async fn poll(svc: &Service, chain: &str, run_id: Option<&str>) -> serde_json::Value {
        body(
            svc.get_quick_setup_run(Parameters(
                crate::tools::write_tools::GetQuickSetupRunArgs {
                    chain: chain.into(),
                    run_id: run_id.map(str::to_string),
                },
            ))
            .await
            .unwrap(),
        )
    }

    /// An up-front refusal never replaces the saved owner batch; the poll keeps the last good result and reports the refusal beside it.
    #[tokio::test]
    async fn a_refused_run_keeps_the_saved_owner_batch() {
        use crate::onboard::quick_setup_job::{Outcome, persist, read_persisted};
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| s.machines.clear()).await;
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let batch = serde_json::json!({"owner_batch_ready": true,
            "corridor": {"generated": {"ok": true, "result": {"tx_builder_json": {"transactions": []}}}}});
        persist(
            &store,
            "mainnet",
            "mainnet-1",
            &Outcome {
                finished_unix: 1,
                result: Ok(batch.clone()),
            },
        )
        .unwrap();
        let e = svc
            .run_quick_setup(Parameters(qs_args("mainnet")))
            .await
            .unwrap_err();
        assert!(
            e.message.contains("no inputs are recorded"),
            "{}",
            e.message
        );
        let polled = poll(&svc, "mainnet", None).await;
        assert_eq!(polled["status"], "finished", "{polled}");
        assert_eq!(polled["result"], batch, "{polled}");
        assert_eq!(polled["latest_attempt"]["ok"], false, "{polled}");
        assert!(
            polled["latest_attempt"]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no inputs are recorded"),
            "{polled}"
        );
        assert_eq!(read_persisted(&store, "mainnet").unwrap()["result"], batch);
    }

    /// A slow run answers in progress, other inputs are refused instead of attached, the poll follows the in-memory run under any name for the network, and a newer run elsewhere is not hidden by it.
    #[tokio::test(start_paused = true)]
    async fn a_slow_run_answers_in_progress_and_the_poll_follows_it() {
        use crate::onboard::quick_setup_job::Outcome;
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| s.machines.clear()).await;
        let fingerprint =
            crate::tools::write_tools::quick_setup_fingerprint("mainnet", &qs_args("mainnet"));
        let (release, gate) = tokio::sync::oneshot::channel::<()>();
        let (run_id, _, _) = svc
            .inner
            .quick_setup_jobs
            .start_or_attach(
                "mainnet",
                &fingerprint,
                serde_json::Value::Null,
                Some(dir.path().join("quick-setup")),
                |_| async move {
                    let _ = gate.await;
                    Outcome {
                        finished_unix: 1,
                        result: Ok(serde_json::json!({"owner_batch_ready": true})),
                    }
                },
            )
            .unwrap();
        let reply = body(
            svc.run_quick_setup(Parameters(qs_args("mainnet")))
                .await
                .unwrap(),
        );
        assert_eq!(reply["in_progress"], true, "{reply}");
        assert_eq!(reply["attached"], true, "{reply}");
        assert_eq!(reply["run_id"], run_id.as_str(), "{reply}");
        assert_eq!(
            reply["next"],
            crate::onboard::quick_setup_job::STILL_RUNNING,
            "{reply}"
        );

        let mut other = qs_args("mainnet");
        other.gas_top_up_revision = Some("another-revision".into());
        let busy = svc.run_quick_setup(Parameters(other)).await.unwrap_err();
        assert!(
            busy.message
                .contains("A different setup run is already in progress for this network"),
            "{}",
            busy.message
        );
        let data = busy.data.unwrap();
        assert_eq!(data["code"], "run_in_progress_with_other_inputs");
        assert_eq!(data["next_action"]["tool"], "get_quick_setup_run");
        assert!(
            !busy.message.contains("get_quick_setup_run"),
            "tool names stay in data"
        );

        let running = poll(&svc, "mainnet", None).await;
        assert_eq!(running["status"], "running", "{running}");
        assert_eq!(
            running["next"],
            crate::onboard::quick_setup_job::STILL_RUNNING,
            "{running}"
        );
        release.send(()).unwrap();
        let mut done = serde_json::Value::Null;
        for _ in 0..100 {
            done = poll(&svc, "Ethereum", None).await;
            if done["status"] == "finished" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(done["status"], "finished", "{done}");
        assert_eq!(done["result"]["owner_batch_ready"], true, "{done}");

        // Another process ran setup since: the old in-memory result no longer
        // answers for "the latest run", but still answers for its own run_id.
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        crate::onboard::last_run::record(
            &store,
            &crate::onboard::last_run::LastRun::now(
                "mainnet",
                "safe_deployed",
                false,
                None,
                None,
                vec![],
            ),
        );
        let latest = poll(&svc, "mainnet", None).await;
        assert_ne!(latest["result"]["owner_batch_ready"], true, "{latest}");
        let own = poll(&svc, "mainnet", Some(&run_id)).await;
        assert_eq!(own["result"]["owner_batch_ready"], true, "{own}");
    }
}

/// `create_operator_keystore`, the headless custody flow through the tool surface, hermetic: the key lands 0600 in this Orbit's state dir with `[signer]` written into this Orbit's config.
#[cfg(feature = "write")]
mod create_keystore {
    use super::*;
    use crate::tools::write_tools::CreateKeystoreArgs;

    /// The reloaded branch of `next`: with a config complete enough for `apply_refresh` to validate, the response reports the signer as live.
    /// Together with the minimal-config test, both directions of "does `next` agree with the `refresh` block" are exercised.
    #[tokio::test]
    async fn a_complete_config_reports_the_signer_as_already_live() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // Complete enough for `apply_refresh` to validate.
        std::fs::write(
            dir.path().join("config.toml"),
            format!(
                r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
"mainnet" = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
                db = dir.path().join("t.db").display(),
                audit = dir.path().join("audit.jsonl").display(),
                rootfile = ROOTFILE_FIXTURE,
            ),
        )
        .unwrap();

        // The real wizard edits RPC before key creation; quoted keys are emitted by starter config, and a duplicate must not prevent refresh.
        crate::migrate::set_rpc_url_in_config(
            &dir.path().join("config.toml"),
            "mainnet",
            &["http://127.0.0.1:1".into()],
            1_756_000_000,
        )
        .unwrap();
        assert!(matches!(
            svc.apply_refresh().await["config"].as_str(),
            Some("reloaded" | "unchanged")
        ));

        let r = svc
            .create_operator_keystore(Parameters(CreateKeystoreArgs { role: None }))
            .await
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();

        assert_eq!(
            v["refresh"]["signer"]["reloaded"], true,
            "the config validates, so the internal refresh must have made the new key live \
             — if this is false the fixture drifted and the assertion below proves nothing: {v}"
        );
        let next = v["next"].as_str().unwrap();
        assert!(
            next.contains("ready in this session"),
            "the signer IS live, so the message must report that rather than ask the user \
             to do anything: {v}"
        );
        assert!(
            !next.contains("RESTART") && !next.to_lowercase().contains("restart the server"),
            "no restart instruction survives on the happy path either: {v}"
        );
        assert!(
            !next.contains("signer is not live yet"),
            "the two branches must be mutually exclusive: {v}"
        );

        // The signer is usable on this instance, the property the message claims.
        let after = svc.signer_state();
        assert!(
            after.wallet.is_some() && after.operator_address.is_some(),
            "`next` says the running server picked up [signer]; the Service must actually \
             hold a wallet, or the message is agreeing with a report that is also wrong"
        );
        assert_eq!(
            after.operator_address.map(|a| a.to_checksum(None)),
            v["address"].as_str().map(|s| s.to_string()),
            "and it must be the key this call just created, not merely SOME key"
        );
    }

    /// The passphrase never reaches the audit log or the config file, and a live key is never clobbered (the response itself carries the backup pair on purpose).
    #[tokio::test]
    async fn the_pair_is_returned_but_never_written_to_the_audit_log_or_config() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // The fixture config exists (the [signer] writer edits in place).
        std::fs::write(
            dir.path().join("config.toml"),
            "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n",
        )
        .unwrap();
        let r = svc
            .create_operator_keystore(Parameters(CreateKeystoreArgs { role: None }))
            .await
            .unwrap();
        let text = r.content[0].as_text().unwrap().text.clone();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["role"], "operator");
        assert_eq!(v["signer_wired"], true);
        // The response names no keystore path; the key is at its known place.
        assert!(v.get("keystore").is_none(), "{v}");
        let ks = dir.path().join("keystore/operator.json");
        assert!(ks.is_file(), "{}", ks.display());
        // The response does not name the passphrase file; it sits at its known place beside the keystore.
        let pf = dir.path().join("keystore/operator.pass");
        assert!(ks.starts_with(dir.path()), "{}", ks.display());
        assert!(pf.starts_with(dir.path()), "{}", pf.display());
        assert_eq!(
            v["config"],
            dir.path().join("config.toml").display().to_string()
        );
        let pass = std::fs::read_to_string(&pf).unwrap();
        assert!(pass.len() >= 32);
        // The tool path carries a pointer, asserted on the whole rendered response against the real secret, so a leak under any other field name fails too.
        assert!(
            !text.contains(pass.trim()),
            "the tool's response carries the passphrase: {text}"
        );
        // No field points the agent at the file, and what the user reads names no host path.
        assert!(v.get("passphrase_file").is_none(), "{v}");
        assert!(
            !v["backup"]["where_the_user_collects_it"]
                .as_str()
                .unwrap_or_default()
                .contains('/'),
            "{v}"
        );
        // The config file gets `[signer]` and never the secret.
        let cfg = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(cfg.contains("[signer]") && !cfg.contains(&pass), "{cfg}");
        let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        assert!(audit.contains("keystore_created"), "{audit}");
        assert!(audit.contains(v["address"].as_str().unwrap()), "{audit}");
        assert!(
            !audit.contains(&pass),
            "the audit line carries the passphrase"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [&ks, &pf] {
                assert_eq!(
                    std::fs::metadata(f).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        // Bound to the property, not a wording: for the operator `[signer]` is written, so `apply_refresh` has run and its report is in this response; the message reports that and does not instruct.
        let next = v["next"].as_str().unwrap();
        // The instruction must be gone, not the word: "no restart is needed" is the honest sentence and must survive.
        assert!(
            !next.contains("RESTART"),
            "the restart instruction is the bug Ale hit; it must not survive here: {v}"
        );
        assert!(
            !next.to_lowercase().contains("restart the server"),
            "same instruction, quieter wording — the sweep that missed three sites missed \
             them by matching vocabulary instead of meaning: {v}"
        );
        // `next` and the `refresh` block are two statements about one fact (is the signer live in this process?) and must agree in both directions.
        let reloaded = v["refresh"]["signer"]["reloaded"]
            .as_bool()
            .unwrap_or(false);
        if reloaded {
            assert!(
                next.contains("ready in this session"),
                "the refresh reloaded the signer, so the message must report it as live \
                 rather than ask for anything: {v}"
            );
        } else {
            assert!(
                next.contains("signer is not live yet"),
                "the refresh did NOT reload the signer, so the message must say so — \
                 claiming the key is live when it is not is worse than the restart \
                 instruction it replaced: {v}"
            );
            assert!(
                next.contains("refresh_state"),
                "when the signer is not live the user needs the remedy named: {v}"
            );
        }
        assert!(v["report"].as_str().unwrap().contains("recorded locally"));
        // A second call refuses to overwrite the live key, verbatim.
        let e = svc
            .create_operator_keystore(Parameters(CreateKeystoreArgs { role: None }))
            .await
            .unwrap_err();
        assert!(e.message.contains("refusing to overwrite"), "{}", e.message);
        // An unknown role is refused at the boundary.
        let e = svc
            .create_operator_keystore(Parameters(CreateKeystoreArgs {
                role: Some("root".into()),
            }))
            .await
            .unwrap_err();
        assert!(e.message.contains("unknown role"), "{}", e.message);
    }

    /// A guardian keystore: same custody, Orbit's config NOT touched,
    /// no reload attempted, and the next step names the watchdog.
    #[tokio::test]
    async fn a_guardian_key_never_touches_the_kit_signer() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let before = "[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n";
        std::fs::write(dir.path().join("config.toml"), before).unwrap();
        let r = svc
            .create_operator_keystore(Parameters(CreateKeystoreArgs {
                role: Some("guardian".into()),
            }))
            .await
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(v["signer_wired"], false);
        assert!(v["config"].is_null());
        assert!(v["refresh"].is_null());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            before
        );
        assert!(v["next"].as_str().unwrap().contains("WATCHDOG"));
    }
}

/// A refused mandate must not be reported as an absent one: a safe with no mandate, one whose hybrid document is refused, and one whose file is unparseable each get their own answer; the refused cases name the broken file, the absent case is not told to draft one.
/// Write builds only: `parse_mandate`/`validate_mandate` live in `policy`, which compiles out without the `write` feature.
#[cfg(feature = "write")]
mod a_refused_mandate_is_not_an_absent_one {
    use super::*;

    /// The hybrid: a per-chain body carrying `[global.caps]`, which the loader refuses because reading it per-chain would govern with the wrong caps.
    const HYBRID: &str = "[mandate]\nversion = 3\nmachine = \"demo\"\n\n\
         [caps]\nper_tx = \"100000\"\ndaily_deployment = \"500000\"\n\n\
         [cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\n\
         [review]\nmode = \"explicit_approval\"\nabove_per_tx = \"5\"\nabove_daily = \"5\"\n\n\
         [global.caps]\nper_tx = \"10\"\ndaily_deployment = \"50\"\n";

    const GARBAGE: &str = "this is not toml @@@@ [[[";

    /// Write `body` (or remove the file) and return the whole rendered
    /// status, as JSON, exactly as a user's screen is built from it.
    async fn screen(dir: &std::path::Path, body: Option<&str>) -> String {
        let svc = offline_service(dir).await;
        let path = dir.join("mandates").join("demo.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        match body {
            Some(b) => std::fs::write(&path, b).unwrap(),
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        serde_json::to_string_pretty(&svc.onboarding_status_for("demo").await).unwrap()
    }

    /// The `mandate_signed` stage alone, where the instruction lives: the whole-screen comparison can differ for other reasons (feed staleness), so the stage is pinned separately.
    fn mandate_stage(screen: &str) -> String {
        let v: serde_json::Value = serde_json::from_str(screen).unwrap();
        v["stages"]
            .as_array()
            .expect("stages")
            .iter()
            .find(|s| s["stage"] == "mandate_signed")
            .expect("the mandate_signed stage must exist, or this test measures nothing")
            .to_string()
    }

    /// The three states must be told apart, in particular "no mandate" from "unreadable mandate".
    #[tokio::test]
    async fn the_three_states_do_not_render_identically() {
        let (d1, d2, d3) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let absent = screen(d1.path(), None).await;
        let hybrid = screen(d2.path(), Some(HYBRID)).await;
        let garbage = screen(d3.path(), Some(GARBAGE)).await;

        assert_ne!(
            absent, hybrid,
            "a REFUSED hybrid document renders identically to having no mandate at all"
        );
        assert_ne!(
            absent, garbage,
            "an UNPARSEABLE document renders identically to having no mandate at all"
        );

        // And the two refusals name their own causes rather than sharing
        // one vague sentence: a reader must learn WHICH thing is wrong.
        assert_ne!(
            hybrid, garbage,
            "two different refusals must not collapse into one message"
        );

        // And at the stage that carries the instruction, not merely somewhere on the screen.
        assert_ne!(
            mandate_stage(&absent),
            mandate_stage(&hybrid),
            "the mandate stage tells a refused hybrid the same thing it tells a blank slate"
        );
        assert_ne!(
            mandate_stage(&absent),
            mandate_stage(&garbage),
            "the mandate stage tells an unparseable document the same thing it tells a \
             blank slate"
        );
    }

    /// The refused screens carry the file to fix and say plainly that writing a new mandate is not the remedy.
    #[tokio::test]
    async fn a_refused_document_names_the_file_and_forbids_the_wrong_remedy() {
        for (label, body) in [("hybrid", HYBRID), ("garbage", GARBAGE)] {
            let dir = tempfile::tempdir().unwrap();
            let s = screen(dir.path(), Some(body)).await;
            assert!(
                s.contains("demo.toml"),
                "{label}: the screen never names the file to fix:\n{s}"
            );
            assert!(
                s.contains("REFUSED"),
                "{label}: the screen never says the document was refused:\n{s}"
            );
            assert!(
                s.contains("not a missing mandate"),
                "{label}: the screen does not distinguish broken from missing:\n{s}"
            );
            assert!(
                !s.contains("the Safe OWNER signs the mandate on the owner page"),
                "{label}: the screen still hands out 'go sign one', which is the wrong \
                 instruction for a broken document — it must be REPLACED, not annotated:\n{s}"
            );
        }
    }

    /// The sentence on the feed stage rather than the mandate one, pinned separately so deleting the `feed_freshness` wiring fails a test.
    #[tokio::test]
    async fn the_feed_stage_reason_also_distinguishes_refused_from_absent() {
        let stage_of = |s: &str, name: &str| -> String {
            let v: serde_json::Value = serde_json::from_str(s).unwrap();
            v["stages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["stage"] == name)
                .unwrap_or_else(|| panic!("no {name} stage"))
                .to_string()
        };

        let d1 = tempfile::tempdir().unwrap();
        let d2 = tempfile::tempdir().unwrap();
        let absent = stage_of(&screen(d1.path(), None).await, "feed_live");
        let refused = stage_of(&screen(d2.path(), Some(HYBRID)).await, "feed_live");

        assert!(
            !absent.contains("propose_global_mandate")
                && !absent.contains("present_mandate_for_signing"),
            "corridor-only feed_live must not send the free working kit to draft a mandate: {absent}"
        );
        assert_ne!(
            absent, refused,
            "the feed stage says the same thing for a refused document as for none — this is \
             the exact sentence the persona run found printed identically in all three states"
        );
        assert!(
            refused.contains("REFUSED"),
            "the feed stage does not say the document was refused: {refused}"
        );
    }

    /// A free / corridor-only fleet with no mandate is not a defect and must not be told to draft one, yet stays distinguishable from refused.
    #[tokio::test]
    async fn a_safe_with_no_mandate_is_not_told_to_draft_one() {
        let dir = tempfile::tempdir().unwrap();
        let s = screen(dir.path(), None).await;
        assert!(
            !s.contains("REFUSED"),
            "a safe with NO mandate must not be described as having a refused one:\n{s}"
        );
        assert!(
            !s.contains("present_mandate_for_signing"),
            "a corridor-only blank slate must not be told to sign a mandate:\n{s}"
        );
        assert!(
            s.contains("do not require a mandate") || s.contains("approve/transfer"),
            "the blank slate must say the free working kit needs no mandate:\n{s}"
        );
    }

    /// The G1 document gets the same treatment: `active_global` catches the error, warns, and returns `None`, which must also read as refused.
    #[tokio::test]
    async fn a_refused_g1_document_is_reported_too() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let path = dir.path().join("mandates").join("global.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Tagged G1, and refused: `[global]` is required and absent.
        std::fs::write(
            &path,
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\"]\n",
        )
        .unwrap();

        let s = serde_json::to_string_pretty(&svc.onboarding_status_for("demo").await).unwrap();
        assert!(
            s.contains("global.toml") && s.contains("REFUSED"),
            "a refused G1 document is invisible on the status surface:\n{s}"
        );
        // At the stage that carries the instruction: a second call site can keep the screen-wide assertion green over a wrong instruction.
        let stage = mandate_stage(&s);
        assert!(
            stage.contains("global.toml"),
            "the mandate stage does not name the refused G1 document: {stage}"
        );
    }
}

/// `configure_safe` (Options 2/3) and `record_quick_setup_inputs`
/// (Option 1): the console's two writes into local config/state — hermetic
/// (the fixture's own config path and state dir), dead RPC.
mod configure_and_inputs {
    use super::*;

    async fn call(r: Result<CallToolResult, McpError>) -> Result<serde_json::Value, McpError> {
        let r = r?;
        let text = r.content[0].as_text().unwrap().text.clone();
        Ok(serde_json::from_str(&text).unwrap())
    }

    const SAFE: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";

    /// A connection on which `SAFE` is a Safe with one approval key: only a Safe that answers is
    /// connected.
    #[cfg(not(feature = "acceptance-fixtures"))]
    async fn a_network_with_the_safe(chain_id: u64) -> String {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let stub = rpc::state(100, 7);
        {
            let safe: Address = SAFE.parse().unwrap();
            let mut st = stub.lock().unwrap();
            st.chain_id = chain_id;
            st.owners
                .insert(safe, (vec![Address::repeat_byte(0xa1)], 1));
            st.code_also.push(safe);
        }
        rpc::enable_module(&stub, SAFE.parse().unwrap(), Address::repeat_byte(0x6b));
        rpc::serve(stub).await
    }

    /// The same, with no module enabled on the Safe.
    async fn a_network_with_no_module(chain_id: u64) -> String {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let stub = rpc::state(100, 7);
        let safe: Address = SAFE.parse().unwrap();
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = chain_id;
            st.owners
                .insert(safe, (vec![Address::repeat_byte(0xa1)], 1));
            st.code_also.push(safe);
        }
        rpc::no_modules(&stub, safe);
        rpc::serve(stub).await
    }

    #[tokio::test]
    async fn configure_safe_refuses_bad_input_at_the_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let lower = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.to_lowercase(),
                chains: None,
                apply_config: Some(false),
            }))
            .await,
        )
        .await
        .unwrap_err();
        assert!(lower.message.contains("checksum"), "{}", lower.message);
        // A chain with no endpoint anywhere: refused naming `rpc`.
        let e = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "nowhere".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: Some(false),
            }))
            .await,
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("supply `rpc`"), "{}", e.message);
        // Already configured on that chain (the fixture's `demo` safe):
        // refused, naming the block.
        let e = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: "0x0000000000000000000000000000000000000001".into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "mainnet".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: Some(false),
            }))
            .await,
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("[safes.demo]"), "{}", e.message);
        // Nothing was written by any of that.
        assert!(!dir.path().join("config.toml").exists());
    }

    /// One wallet per network: a new Safe on a network whose setup records belong to another configured
    /// Safe is refused before anything is written. Adopting a Safe on a network without such records, and
    /// setting the module of a placeholder block, still work.
    #[tokio::test]
    async fn configure_safe_refuses_a_second_wallet_where_another_holds_the_setup() {
        use crate::onboard::quick_setup as qs;
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let demo = svc.machine_cfg("demo").unwrap();
        let add = |chain: &str, rpc: Option<&str>, safe: &str| {
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: safe.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: chain.into(),
                    rpc: rpc.map(str::to_string),
                    module: None,
                }]),
                apply_config: Some(false),
            }))
        };
        // Without setup records, a second Safe on the network is adopted as before.
        let before = call(add("mainnet", None, SAFE).await).await;
        assert!(before.is_ok(), "{before:?}");
        // The demo Safe's quick setup holds the network.
        let store = qs::Store::new(svc.settings().state_dir().join("quick-setup"));
        let mut held = qs::module_in_owner_batch_receipt("mainnet", demo.safe, None);
        held.state = qs::QuickSetupState::SafeDeployed;
        store.put(&held).unwrap();
        assert_eq!(
            store
                .get("mainnet", qs::QuickSetupState::SafeDeployed)
                .unwrap()
                .and_then(|r| r.actual),
            Some(demo.safe),
            "the fixture's record names the demo Safe"
        );
        let e = call(add("mainnet", None, SAFE).await).await.unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "one_wallet_per_network");
        assert_eq!(e.message, qs::NETWORK_ALREADY_HAS_A_WALLET);
        assert!(!dir.path().join("config.toml").exists(), "nothing written");
        // Another network, where no other Safe holds the records: adopted as before.
        let other = call(add("base", Some("https://base.example"), SAFE).await).await;
        assert!(other.is_ok(), "{other:?}");
        // The Safe that holds the records is never refused by this rule (same address: the existing
        // already-configured answer).
        let same = call(add("mainnet", None, &demo.safe.to_checksum(None)).await)
            .await
            .unwrap_err();
        assert_ne!(
            same.data.as_ref().map(|d| d["code"].clone()),
            Some(serde_json::json!("one_wallet_per_network")),
            "{same:?}"
        );
        assert!(same.message.contains("[safes.demo]"), "{}", same.message);
    }

    /// The setup batch for a Safe on a network whose setup records another configured Safe holds is refused
    /// before anything is built, so no signable batch is offered that Orbit would refuse later. The Safe that
    /// holds the records is not refused by this rule.
    #[tokio::test]
    async fn the_setup_batch_refuses_a_second_wallet_where_another_holds_the_setup() {
        use crate::onboard::quick_setup as qs;
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| {
            let mut c = s.machines["demo"].clone();
            c.safe = SAFE.parse().unwrap();
            s.machines.insert("second".into(), c);
        })
        .await;
        let demo = svc.machine_cfg("demo").unwrap();
        let batch = |machine: &str| {
            svc.generate_onboarding_batch(Parameters(GenerateOnboardingBatchArgs {
                machine: Some(machine.into()),
                accept_suspect_routes: None,
                bridge_loss_cap_bps: None,
            }))
        };
        let code = |r: Result<CallToolResult, McpError>| {
            r.err().and_then(|e| e.data).map(|d| d["code"].clone())
        };
        let rule = Some(serde_json::json!("one_wallet_per_network"));
        // Without setup records, this rule refuses nothing.
        assert_ne!(code(batch("second").await), rule);
        let store = qs::Store::new(svc.settings().state_dir().join("quick-setup"));
        let mut held = qs::module_in_owner_batch_receipt("mainnet", demo.safe, None);
        held.state = qs::QuickSetupState::SafeDeployed;
        store.put(&held).unwrap();
        let e = batch("second").await.unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "one_wallet_per_network");
        assert_eq!(e.message, qs::NETWORK_ALREADY_HAS_A_WALLET);
        assert_ne!(
            code(batch("demo").await),
            rule,
            "the Safe holding the records"
        );
    }

    /// The module-placeholder path (setting the module of an already configured Safe) is not this rule:
    /// it never answers one_wallet_per_network, even while that Safe holds the network's setup records.
    #[tokio::test]
    async fn configure_safe_placeholder_path_is_not_the_one_wallet_rule() {
        use crate::onboard::quick_setup as qs;
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| {
            s.machines.get_mut("demo").unwrap().module = alloy::primitives::Address::ZERO;
        })
        .await;
        let demo = svc.machine_cfg("demo").unwrap();
        let store = qs::Store::new(svc.settings().state_dir().join("quick-setup"));
        let mut held = qs::module_in_owner_batch_receipt("mainnet", demo.safe, None);
        held.state = qs::QuickSetupState::SafeDeployed;
        store.put(&held).unwrap();
        let r = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: demo.safe.to_checksum(None),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "mainnet".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: Some(false),
            }))
            .await,
        )
        .await;
        if let Err(e) = &r {
            assert_ne!(
                e.data.as_ref().map(|d| d["code"].clone()),
                Some(serde_json::json!("one_wallet_per_network")),
                "{e:?}"
            );
        }
    }

    /// `rpc` passes the rule record_rpc_profile applies: https, or plain http only to a node on
    /// this device. Anything else is refused in the same words, before the address is asked
    /// anything, without repeating it, and nothing is written.
    #[tokio::test]
    async fn configure_safe_takes_an_rpc_only_over_https_or_from_this_device() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let with_rpc = |rpc: &str, apply: bool| {
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "base".into(),
                    rpc: Some(rpc.into()),
                    module: None,
                }]),
                apply_config: Some(apply),
            }))
        };
        for remote in ["http://203.0.113.7:8545", "http://rpc.example.org/v1/key"] {
            for apply in [false, true] {
                let e = call(with_rpc(remote, apply).await).await.unwrap_err();
                assert_eq!(
                    e.message,
                    format!(
                        "The supplied RPC URL {}",
                        crate::onboard::rpc_choice::PLAIN_HTTP_REFUSED
                    )
                );
                assert!(!e.message.contains("203.0.113.7") && !e.message.contains("example"));
            }
        }
        for bad in ["file:///etc/hosts", "ws://127.0.0.1:8545", "not a url", ""] {
            let e = call(with_rpc(bad, true).await).await.unwrap_err();
            assert_eq!(
                e.message, "The supplied RPC URL is not an http(s) endpoint",
                "{bad}"
            );
        }
        assert!(!dir.path().join("config.toml").exists(), "nothing written");
        // A node on this device and an https address are taken as before (dead here: the probe
        // reads "could not check", and the dry run still names the wallet).
        for ok in [
            "http://127.0.0.1:1",
            "http://localhost:1",
            "https://127.0.0.1:1",
        ] {
            let v = call(with_rpc(ok, false).await).await.unwrap();
            assert_eq!(v["chains"][0]["rpc_source"], "supplied", "{ok}: {v}");
            assert_eq!(v["chains"][0]["name"], "base-safe", "{ok}");
        }
    }

    /// An alias or another capitalisation of a known network is written under the canonical
    /// name, so a second Safe there is `<chain>-safe-<last4>` (after the owner's `<chain>-safe`),
    /// never a new `BASE-safe` or `ethereum-safe` that sorts ahead of it. A canonical name
    /// behaves as it always did.
    #[tokio::test]
    async fn configure_safe_writes_a_known_network_under_its_canonical_name() {
        let dir = tempfile::tempdir().unwrap();
        // The owner's own Safes: `mainnet-safe` and `base-safe`.
        let svc = offline_service_with(dir.path(), |s| {
            let demo = s.machines.remove("demo").unwrap();
            let mut base = demo.clone();
            base.chain = "base".into();
            base.default_context = false;
            s.machines.insert("mainnet-safe".into(), demo);
            s.machines.insert("base-safe".into(), base);
            s.rpc_urls.insert(
                "base".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let named = |chain: &str, rpc: Option<&str>| {
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: chain.into(),
                    rpc: rpc.map(str::to_string),
                    module: None,
                }]),
                apply_config: Some(false),
            }))
        };
        let tail = SAFE[SAFE.len() - 4..].to_lowercase();
        for (given, canonical) in [
            ("BASE", "base"),
            ("Base", "base"),
            ("base", "base"),
            ("ethereum", "mainnet"),
            ("ETHEREUM", "mainnet"),
            ("mainnet", "mainnet"),
        ] {
            for rpc in [None, Some("http://127.0.0.1:1")] {
                let v = call(named(given, rpc).await).await.unwrap();
                let name = format!("{canonical}-safe-{tail}");
                assert_eq!(v["chains"][0]["chain"], canonical, "{given}: {v}");
                assert_eq!(v["chains"][0]["name"], name, "{given}: {v}");
                assert_eq!(v["probes"][0]["chain"], canonical, "{given}: {v}");
                assert!(
                    name.as_str() > format!("{canonical}-safe").as_str(),
                    "sorts after the owner's block"
                );
            }
        }
        // The same network twice in one call is still one network.
        let e = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(
                    ["base", "BASE"]
                        .into_iter()
                        .map(|chain| ConfigureSafeChain {
                            chain: chain.into(),
                            rpc: None,
                            module: None,
                        })
                        .collect(),
                ),
                apply_config: Some(false),
            }))
            .await,
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("named twice"), "{}", e.message);
    }

    /// The spelling rule on its own: known aliases fold, a config that already uses a spelling
    /// keeps it, and an unknown name is untouched.
    #[tokio::test]
    async fn the_config_spelling_of_a_network_is_canonical_unless_the_config_already_uses_another()
    {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let settings = svc.settings();
        let name = |raw: &str| crate::safe_config::config_chain_name(raw, &settings);
        assert_eq!(name("BASE"), "base");
        assert_eq!(name("ethereum"), "mainnet");
        assert_eq!(name("mainnet"), "mainnet");
        assert_eq!(name("Nowhere"), "Nowhere");
        let mut spelled = settings.clone();
        spelled.rpc_urls.insert(
            "ethereum".into(),
            crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
        );
        assert_eq!(
            crate::safe_config::config_chain_name("ethereum", &spelled),
            "ethereum"
        );
        assert_eq!(
            crate::safe_config::config_chain_name("ETHEREUM", &spelled),
            "mainnet"
        );
    }

    /// Dead RPC: every probe reads "could not check" (never "no
    /// contract"), identification says it could not run, and with
    /// `apply_config=false` the report says connecting it now would be
    /// refused — and writes nothing.
    #[tokio::test]
    async fn configure_safe_reports_honestly_offline_and_writes_nothing_on_dry_run() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let v = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "mainnet".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: Some(false),
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(v["probes"][0]["kind"], "unreachable");
        assert!(
            v["probes"][0]["probe"]
                .as_str()
                .unwrap()
                .contains("could not check"),
            "{v}"
        );
        assert_eq!(v["chains"][0]["name"], "mainnet-safe");
        assert!(v["chains"][0]["module"].is_null());
        assert_eq!(v["chains"][0]["module_source"], "none");
        assert!(
            v["chains"][0]["identification"][0]
                .as_str()
                .unwrap()
                .contains("could not run"),
            "{v}"
        );
        assert_eq!(v["config"]["applied"], false);
        // Not read, so it wouldn't be connected, and the dry run doesn't say it would.
        assert_eq!(v["config"]["would_write"], serde_json::json!([]), "{v}");
        assert!(v["next"].as_str().unwrap().contains("refused"), "{v}");
        assert!(v["refresh"].is_null());
        assert!(!dir.path().join("config.toml").exists());
    }

    /// The write: the fixture's config path (no file yet ⇒ the starter
    /// with the real values), then the hot-reload picks the new block up
    /// — from THAT file, not the process-global one.
    // The reload of a config naming the real feed catalog: a normal build's path. A test build
    // refuses that config at load (settings::load_unless_fixtures_refuse pins it).
    #[cfg(not(feature = "acceptance-fixtures"))]
    #[tokio::test]
    async fn configure_safe_writes_this_services_config_and_reloads_it() {
        let dir = tempfile::tempdir().unwrap();
        let url = a_network_with_the_safe(8453).await;
        let svc = offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert("base".into(), crate::settings::Endpoints::One(url));
        })
        .await;
        let cfg_path = svc.settings().config_path();
        assert!(cfg_path.starts_with(dir.path()));
        let v = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "base".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(v["config"]["created"], true, "{v}");
        assert_eq!(v["config"]["machines"][0], "base-safe");
        let written = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(written.contains("[safes.base-safe]"), "{written}");
        assert!(written.contains(&format!("safe = \"{SAFE}\"")));
        // The reload read the file just written: the new machine is live.
        assert!(
            svc.settings().machines.contains_key("base-safe"),
            "refresh: {}",
            v["refresh"]
        );
        assert_eq!(svc.resolve_machine(None).unwrap().0, "base-safe");
        assert_eq!(v["chains"][0]["orbits_module"], "enabled", "{v}");
        assert!(v["next"].as_str().unwrap().contains("is connected"), "{v}");
    }

    /// A configured machine with an unhealthy checkout is refused, never silently given the production catalog; the refusal names what was configured.
    #[tokio::test]
    async fn a_configured_machine_with_a_broken_checkout_is_refused_not_substituted() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| {
            s.compose = Some(crate::settings::ComposeSection {
                // Deliberately absent: `assets_present` is a directory-SHAPE
                // check, and a missing or partial tree is the whole trigger.
                integrations_dir: "/tmp/makinax-test/no-such-checkout".into(),
                integrations_ref: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
                integrations_repo: Some("MakinaHQ/makina-test-integrations".into()),
            });
        })
        .await;

        let err = svc
            .staged_integrations()
            .expect_err("a configured machine must not be silently re-pointed")
            .to_string();
        assert!(
            err.contains("MakinaHQ/makina-test-integrations"),
            "the refusal must name the CONFIGURED source: {err}"
        );
        assert!(
            err.contains("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            "…and the configured ref: {err}"
        );
        assert!(
            err.contains("no-such-checkout"),
            "…and the directory that was missing: {err}"
        );
        assert!(
            err.contains("git clone"),
            "…and the one command that fixes it: {err}"
        );
    }

    /// And the DEFAULT machine is untouched: with no `[compose]` at all
    /// there is nothing configured to discard, so auto-staging keeps its
    /// reviewed promise — the user never learns git exists.
    #[tokio::test]
    async fn an_unconfigured_machine_still_auto_stages() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        assert!(
            svc.settings().compose.is_none(),
            "fixture precondition: no [compose] — otherwise this asserts nothing"
        );
        // This runs to completion and shells out to git.
        let staged = svc.staged_integrations();
        let err = staged.as_ref().err().map(|e| e.to_string());
        assert!(
            !err.as_deref().is_some_and(|e| e.contains("REFUSING")),
            "an unconfigured machine must never hit the configured-machine refusal: {err:?}"
        );

        // Where it staged, not only which arm it took: auto-staging resolves the state dir through this Service's own, never the process-global `settings::state_dir()`.
        match &staged {
            Ok((d, _)) => assert!(
                std::path::Path::new(d).starts_with(dir.path()),
                "auto-staging resolved to `{d}`, which is outside this fixture's state dir \
                 — on a developer machine that is a git clone into their live ~/.orbit"
            ),
            // Named rather than passed over: when git cannot run, the scoping above went unchecked and the isolation script is the remaining backstop.
            Err(e) => assert!(
                e.to_string().contains("git"),
                "staging failed for a reason unrelated to git, so where it would have \
                 staged was never checked: {e}"
            ),
        }
    }

    /// After a runtime fleet change (configure_safe wrote a new block and reloaded), the mandate registry governs the new fleet.
    // Normal build only, as above: a test build refuses the reloaded config at load.
    #[cfg(all(feature = "write", not(feature = "acceptance-fixtures")))]
    #[tokio::test]
    async fn a_fleet_change_on_refresh_rebuilds_the_mandate_registry() {
        let dir = tempfile::tempdir().unwrap();
        let url = a_network_with_the_safe(8453).await;
        let svc = offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert("base".into(), crate::settings::Endpoints::One(url));
        })
        .await;
        assert_eq!(svc.pipeline().mandates.configured_safes(), ["demo"]);
        let v = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "base".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(v["config"]["created"], true, "{v}");
        // The starter written has ONE machine, base-safe; the registry
        // now governs exactly that.
        assert_eq!(svc.pipeline().mandates.configured_safes(), ["base-safe"]);
    }

    /// `orbit-mcp init`'s zero-address placeholder is NOT a safe: the status
    /// answers the blank slate, naming the placeholder block, instead of
    /// diagnosing module 0x0…0.
    #[tokio::test]
    async fn a_zero_address_placeholder_machine_is_the_blank_slate() {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.my-safe]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        assert_hermetic(&settings, dir.path());
        let svc = Service::new(settings).await.unwrap();
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(st["safe"].is_null(), "{st}");
        let note = st["safe_note"].as_str().unwrap();
        assert!(
            note.contains("[safes.my-safe]") && note.contains("placeholder"),
            "{note}"
        );
        assert!(st["quick_setup"]["mainnet"].is_object());
        assert_eq!(st["ask_first"]["record_with"], "record_onboarding_surface");
        assert_eq!(st["current"], "surface");
        assert!(
            st["next"]
                .as_str()
                .unwrap_or("")
                .contains("record_onboarding_surface"),
            "blank slate next is UI vs Chat first: {st}"
        );

        let rec = call(
            svc.record_onboarding_surface(Parameters(RecordOnboardingSurfaceArgs {
                browser_access: Some("local".into()),
                browser_evidence: Some("Test fixture: user browser shares this host".into()),
                chain: None,
                surface: "wizard".into(),
            }))
            .await,
        )
        .await
        .unwrap();
        let wizard_next = rec["next"].as_str().unwrap_or("");
        // The agent opens the page with a tool and waits; the read-only build has no such tool and hands over to chat.
        assert!(
            !wizard_next.contains("owner-url")
                && if cfg!(feature = "write") {
                    wizard_next.contains("open_owner_wizard")
                } else {
                    !wizard_next.contains("open_owner_wizard")
                        && wizard_next.contains("surface=chat")
                },
            "wizard next is an MCP hand-over, not a terminal command: {rec}"
        );
        assert!(!wizard_next.contains("hand over the printed"), "{rec}");
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(
            st.get("ask_first").is_none() || st["ask_first"].is_null(),
            "recording the surface clears ask_first: {st}"
        );
        assert_ne!(st["current"], "surface", "{st}");
    }

    #[tokio::test]
    async fn recording_chat_makes_next_the_agent_keystore() {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "http://127.0.0.1:1"

[safes.my-safe]
chain = "base"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        assert_hermetic(&settings, dir.path());
        let svc = Service::new(settings).await.unwrap();
        svc.record_onboarding_surface(Parameters(RecordOnboardingSurfaceArgs {
            browser_access: Some("local".into()),
            browser_evidence: Some("Test fixture: user browser shares this host".into()),
            chain: Some("base".into()),
            surface: "chat".into(),
        }))
        .await
        .unwrap();
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(st["current"], "keystore", "{st}");
        assert_eq!(st["rail"]["never_owner_serve"], true, "{st}");
        let next = st["next"].as_str().unwrap_or("");
        assert!(next.contains("create_operator_keystore"), "{st}");
        assert!(!next.contains("owner-serve"), "{st}");
    }

    async fn chat_kit_on_mainnet(dir: &std::path::Path, extra_rpc: &str) -> Service {
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"
{extra}

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            extra = extra_rpc,
            rootfile = ROOTFILE_FIXTURE,
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.to_path_buf());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        std::fs::write(dir.join("config.toml"), &toml).unwrap();
        super::assert_hermetic(&settings, dir);
        std::fs::create_dir_all(dir.join("keystore")).unwrap();
        std::fs::write(dir.join("keystore").join("operator.json"), "{}").unwrap();
        let store = crate::onboard::quick_setup::Store::new(dir.join("quick-setup"));
        store
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(crate::onboard::quick_setup::QuickSetupInputs::d3_only(
                    vec![SAFE.parse().unwrap()],
                    1,
                )),
            })
            .unwrap();
        store
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                chain: "mainnet".into(),
                predicted: None,
                actual: Some(settings.machines["demo"].safe),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        let svc = Service::new(settings).await.unwrap();
        svc.record_onboarding_surface(Parameters(RecordOnboardingSurfaceArgs {
            browser_access: Some("local".into()),
            browser_evidence: Some("Test fixture: user browser shares this host".into()),
            chain: None,
            surface: "chat".into(),
        }))
        .await
        .unwrap();
        svc
    }

    #[tokio::test]
    async fn add_chain_status_asks_rpc_when_the_target_is_not_configured() {
        let dir = tempfile::tempdir().unwrap();
        let svc = chat_kit_on_mainnet(dir.path(), "").await;
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("base".into()),
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(st["add_chain"]["from"], "mainnet", "{st}");
        assert_eq!(st["add_chain"]["to"], "base", "{st}");
        assert_eq!(st["current"], "rpc_choice", "{st}");
        let next = st["next"].as_str().unwrap_or("");
        assert!(next.contains("record_rpc_profile"), "{st}");
        assert!(next.contains("`base`"), "{st}");
        assert_eq!(st["add_chain"]["source_signers"][0], SAFE, "{st}");
        assert_eq!(st["add_chain"]["source_threshold"], 1, "{st}");
    }

    #[tokio::test]
    async fn add_chain_status_confirms_source_signers_when_rpc_exists() {
        let dir = tempfile::tempdir().unwrap();
        let svc = chat_kit_on_mainnet(dir.path(), "base = \"http://127.0.0.1:1\"\n").await;
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("base".into()),
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(st["add_chain"]["from"], "mainnet", "{st}");
        assert_eq!(st["current"], "collect_inputs", "{st}");
        let next = st["next"].as_str().unwrap_or("");
        assert!(next.contains("Adding `base`"), "{st}");
        assert!(next.contains(SAFE), "{st}");
        assert!(next.contains("Do not recut the operator keystore"), "{st}");
        assert!(next.contains("Do not remint a catalog key"), "{st}");
        assert!(
            next.contains(
                "acquire_credential with this safe: it sets up the free access key by itself"
            ),
            "{st}"
        );
        assert!(!next.contains("explicit approval"), "{st}");
    }

    /// With the source Safe's owners readable on chain through the reference connections, add-network copies them and asks for no separate confirmation; unreadable, it falls back to review.
    // Uses the write-only policy module (read-only build: no policy).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn add_chain_status_copies_the_current_source_owners() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let dir = tempfile::tempdir().unwrap();
        let svc = chat_kit_on_mainnet(dir.path(), "base = \"http://127.0.0.1:1\"\n").await;
        let source_safe: alloy::primitives::Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        let mut urls = Vec::new();
        for _ in 0..2 {
            let stub = rpc::state(16, 0x11);
            stub.lock()
                .unwrap()
                .owners
                .insert(source_safe, (vec![SAFE.parse().unwrap()], 1));
            urls.push(rpc::serve(stub).await);
        }
        crate::onboard::reference_rpc::set_test_references(urls);
        let status = || async {
            call(
                svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: None,
                    chain: Some("base".into()),
                }))
                .await,
            )
            .await
            .unwrap()
        };
        let st = status().await;
        assert_eq!(st["add_chain"]["owners_copied"], true, "{st}");
        assert_eq!(
            st["add_chain"]["mandate"],
            serde_json::json!({"active": false, "uncovered": false}),
            "{st}"
        );
        assert_eq!(st["add_chain"]["source_signers"][0], SAFE, "{st}");
        let next = st["next"].as_str().unwrap_or("");
        assert!(next.contains("do not ask them to confirm"), "{st}");
        assert!(next.contains(SAFE), "{st}");

        // The shared add-network context carries the copy too, with no
        // separate review; the revision is the one the local read gives.
        let args = || crate::onboard::add_chain_context::Args {
            source_safe: "demo".into(),
            expected_source_safe: source_safe,
            expected_source_chain_id: 1,
            destination_chain: "base".into(),
            destination_safe: None,
            expected_destination_safe: None,
            return_to: crate::onboard::add_chain_context::ReturnTo::ManageNetworks,
        };
        let ctx = call(svc.get_add_chain_context(Parameters(args())).await)
            .await
            .unwrap();
        assert_eq!(ctx["copied_owners"]["owners"][0], SAFE, "{ctx}");
        assert!(ctx["copied_packages"].is_array(), "{ctx}");
        assert_eq!(ctx["copied_owners"]["threshold"], 1, "{ctx}");
        assert_eq!(ctx["inheritance_requires_review"], false, "{ctx}");
        let local = crate::onboard::add_chain_context::read(&svc.settings(), &args()).unwrap();
        assert_eq!(ctx["revision"], local["revision"]);

        crate::onboard::reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
        crate::onboard::copied_owners::forget_cached(dir.path());
        let ctx = call(svc.get_add_chain_context(Parameters(args())).await)
            .await
            .unwrap();
        assert!(ctx.get("copied_owners").is_none(), "{ctx}");
        assert_eq!(ctx["inheritance_requires_review"], true, "{ctx}");
        let st = status().await;
        assert_eq!(st["add_chain"]["owners_copied"], false, "{st}");
        // Signed limits naming only the source Safe: the new network's Safe
        // is not covered yet.
        let mut active = crate::policy::profile::derive(
            &crate::policy::profile::Profile {
                intent: crate::policy::profile::Intent::Yield,
                assets: vec![],
                intended_deposit: "5000".into(),
                risk: crate::policy::profile::RiskTier::Cautious,
                allow_debt: Some(false),
                no_review: false,
            },
            vec!["mainnet".into()],
            1,
        )
        .expect("derives");
        active.mandate.safes = vec!["demo".into()];
        svc.pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        let st = status().await;
        assert_eq!(
            st["add_chain"]["mandate"],
            serde_json::json!({"active": true, "uncovered": true}),
            "{st}"
        );
        assert!(
            st["next"].as_str().unwrap_or("").contains("Confirm these"),
            "{st}"
        );
    }

    /// On add-network, record_quick_setup_inputs says whether the recorded wallets are the source Safe's current ones; a different set makes the agent show both and ask.
    #[tokio::test]
    async fn add_network_inputs_say_whether_the_wallets_match_the_source() {
        use crate::onboard::rpc_stub_tests_support as rpc;
        let dir = tempfile::tempdir().unwrap();
        let svc = chat_kit_on_mainnet(dir.path(), "base = \"http://127.0.0.1:1\"\n").await;
        let source_safe: alloy::primitives::Address = "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap();
        let mut urls = Vec::new();
        for _ in 0..2 {
            let stub = rpc::state(16, 0x11);
            stub.lock()
                .unwrap()
                .owners
                .insert(source_safe, (vec![SAFE.parse().unwrap()], 1));
            urls.push(rpc::serve(stub).await);
        }
        crate::onboard::reference_rpc::set_test_references(urls);
        let revision = || async {
            let ctx = call(
                svc.get_add_chain_context(Parameters(crate::onboard::add_chain_context::Args {
                    source_safe: "demo".into(),
                    expected_source_safe: source_safe,
                    expected_source_chain_id: 1,
                    destination_chain: "base".into(),
                    destination_safe: None,
                    expected_destination_safe: None,
                    return_to: crate::onboard::add_chain_context::ReturnTo::ManageNetworks,
                }))
                .await,
            )
            .await
            .unwrap();
            ctx["revision"].as_str().unwrap().to_string()
        };
        let record = |signer: &str, rev: String| RecordQuickSetupInputsArgs {
            setup_scope: Some(crate::onboard::setup_scope::Scope {
                expected_destination_chain_id: 8453,
                source_safe: Some("demo".into()),
                expected_source_safe: Some(source_safe),
                expected_source_chain_id: Some(1),
                context_revision: Some(rev),
                return_to: Some(crate::onboard::add_chain_context::ReturnTo::ManageNetworks),
                ..Default::default()
            }),
            setup_plan: None,
            chain: "base".into(),
            signers: vec![signer.into()],
            threshold: 1,
            tier: None,
            preset: None,
            balance_anchor: None,
            allow_debt: None,
            module_cooldown_seconds: Some(120),
            style: None,
        };
        let same = call(
            svc.record_quick_setup_inputs(Parameters(record(SAFE, revision().await)))
                .await,
        )
        .await
        .unwrap();
        assert_eq!(same["owners_match_source"], true, "{same}");
        // No shell form before the Safe exists.
        assert!(same["command_alternative"].is_null(), "{same}");
        let other = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let diff = call(
            svc.record_quick_setup_inputs(Parameters(record(other, revision().await)))
                .await,
        )
        .await
        .unwrap();
        assert_eq!(diff["owners_match_source"], false, "{diff}");
        assert_eq!(diff["source_owners"]["signers"][0], SAFE, "{diff}");
        let next = diff["next"].as_str().unwrap();
        assert!(
            next.contains("side by side") && next.contains("ask"),
            "{next}"
        );
    }

    #[tokio::test]
    async fn omitting_chain_after_a_kit_exists_is_not_add_chain() {
        let dir = tempfile::tempdir().unwrap();
        let svc = chat_kit_on_mainnet(dir.path(), "").await;
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(
            st.get("add_chain").is_none() || st["add_chain"].is_null(),
            "omitting chain must not steal first sitting into add-chain: {st}"
        );
        assert_ne!(st["current"], "rpc_choice", "{st}");
    }

    #[tokio::test]
    async fn naming_the_chain_the_safe_already_runs_on_is_not_add_chain() {
        let dir = tempfile::tempdir().unwrap();
        let svc = chat_kit_on_mainnet(dir.path(), "base = \"http://127.0.0.1:1\"\n").await;
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("mainnet".into()),
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(
            st.get("add_chain").is_none() || st["add_chain"].is_null(),
            "{st}"
        );
    }

    #[tokio::test]
    async fn record_quick_setup_inputs_refuses_a_chain_paused_for_new_setup() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |s| {
            s.rpc_urls.insert(
                "optimism".into(),
                crate::settings::Endpoints::One("http://127.0.0.1:1".into()),
            );
        })
        .await;
        let e = call(
            svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
                setup_scope: None,
                setup_plan: None,
                chain: "optimism".into(),
                signers: vec![SAFE.into()],
                threshold: 1,
                tier: None,
                preset: None,
                balance_anchor: None,
                allow_debt: None,
                module_cooldown_seconds: None,
                style: None,
            }))
            .await,
        )
        .await
        .unwrap_err();
        assert!(
            e.message.contains("not available in this release"),
            "{}",
            e.message
        );
        assert!(
            e.message.to_ascii_lowercase().contains("optimism"),
            "{}",
            e.message
        );
    }

    /// A public connection never replaces the owner's own connection unless they asked for exactly that (replace_private: true); nothing on disk changes on the refusal.
    #[tokio::test]
    async fn a_public_connection_never_silently_replaces_a_private_one() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let chain = svc.settings().machines["demo"].chain.clone();
        let before = svc.settings().rpc_urls.get(&chain).map(|e| e.list());
        assert!(
            before
                .as_ref()
                .is_some_and(|l| !crate::onboard::rpc_choice::public_rpcs_for(&chain)
                    .contains(&l[0].as_str())),
            "non-vacuity: the fixture's connection is not a public one"
        );
        let config_before = std::fs::read(svc.settings().config_path()).ok();
        let e = call(
            svc.record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: None,
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "public".into(),
                url: None,
                urls: vec![],
                chain: Some(chain.clone()),
            }))
            .await,
        )
        .await
        .unwrap_err();
        let data = e.data.clone().unwrap_or_default();
        assert_eq!(data["code"], "private_connection_kept", "{e:?}");
        assert!(
            e.message
                .contains("already uses your own network connection"),
            "{}",
            e.message
        );
        assert!(
            !e.message.contains("RPC") && !e.message.contains("rpc"),
            "{}",
            e.message
        );
        assert_eq!(
            svc.settings().rpc_urls.get(&chain).map(|e| e.list()),
            before
        );
        assert_eq!(
            std::fs::read(svc.settings().config_path()).ok(),
            config_before
        );
        // Asked explicitly: the guard steps aside (whatever happens next is
        // the normal path, never this refusal).
        let asked = call(
            svc.record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: Some(true),
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "public".into(),
                url: None,
                urls: vec![],
                chain: Some(chain),
            }))
            .await,
        )
        .await;
        if let Err(e) = asked {
            assert_ne!(
                e.data.unwrap_or_default()["code"],
                "private_connection_kept"
            );
        }
    }

    #[tokio::test]
    async fn record_rpc_profile_refuses_a_chain_the_kit_does_not_support() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let e = call(
            svc.record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: None,
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "private".into(),
                url: Some("https://example.invalid".into()),
                urls: vec![],
                chain: Some("arbitrum".into()),
            }))
            .await,
        )
        .await
        .unwrap_err();
        assert!(
            e.message.contains("no verified network profile"),
            "{}",
            e.message
        );
    }

    #[tokio::test]
    async fn initial_chain_choice_persists_switches_and_rejects_stale_rpc() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n",
            dir.path().join("t.db"), dir.path().join("audit.jsonl")
        )).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        assert_hermetic(&settings, dir.path());
        let svc = Service::new(settings).await.unwrap();
        // A fresh Orbit starts on Base only; the other networks are refused with
        // the note and leave no recorded choice behind.
        for chain in ["mainnet", "hyperevm"] {
            let refused = svc
                .record_onboarding_surface(Parameters(RecordOnboardingSurfaceArgs {
                    browser_access: Some("local".into()),
                    browser_evidence: Some("Test fixture: user browser shares this host".into()),
                    surface: "wizard".into(),
                    chain: Some(chain.into()),
                }))
                .await
                .unwrap_err();
            assert!(
                refused.message.contains("can be added after onboarding"),
                "{}",
                refused.message
            );
            assert_eq!(crate::onboard::surface::load_chain(dir.path()), None);
        }
        svc.record_onboarding_surface(Parameters(RecordOnboardingSurfaceArgs {
            browser_access: Some("local".into()),
            browser_evidence: Some("Test fixture: user browser shares this host".into()),
            surface: "wizard".into(),
            chain: Some("base".into()),
        }))
        .await
        .unwrap();
        assert_eq!(
            crate::onboard::surface::load_chain(dir.path()).as_deref(),
            Some("base")
        );
        let error = svc
            .record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: None,
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "private".into(),
                url: Some("https://example.invalid/secret-test-key".into()),
                urls: vec![],
                chain: Some("mainnet".into()),
            }))
            .await
            .unwrap_err();
        assert!(
            error
                .message
                .contains("differs from the selected initial network")
        );
        assert!(!error.message.contains("secret-test-key"));
        let status = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(status["initial_chain"], "base");
        assert_eq!(status["initial_corridor"], true);
        assert_eq!(status["initial_chain_can_change"], true);
        assert!(status["batch_prerequisites"].is_null());
    }

    /// A chain recorded before the Base-only boundary with nothing started is
    /// superseded: the status shows the picker again and says why. Recorded
    /// inputs on that chain keep it as a genuine resume.
    #[tokio::test]
    async fn a_superseded_initial_chain_returns_to_the_picker_but_started_work_resumes() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings: crate::settings::Settings = toml::from_str(&format!(
            "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n",
            dir.path().join("t.db"), dir.path().join("audit.jsonl")
        )).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        assert_hermetic(&settings, dir.path());
        // Written by a pre-boundary release, so the tool did not refuse it.
        crate::onboard::surface::record_chain(dir.path(), "mainnet").unwrap();
        crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Chat)
            .unwrap();
        let svc = Service::new(settings).await.unwrap();
        let status = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(status["initial_chain"].is_null(), "{status}");
        assert_eq!(status["initial_chain_superseded"], "mainnet");
        assert_eq!(status["current"], "initial_chain");
        let next = status["next"].as_str().unwrap();
        assert!(next.contains("Ethereum was selected earlier"), "{next}");
        assert!(next.contains("Initial setup runs on Base"), "{next}");
        let refused = svc
            .record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: None,
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "private".into(),
                url: Some("https://example.invalid/secret-test-key".into()),
                urls: vec![],
                chain: Some("mainnet".into()),
            }))
            .await
            .unwrap_err();
        assert!(
            refused.message.contains("can be added after onboarding"),
            "{}",
            refused.message
        );
        assert!(!refused.message.contains("secret-test-key"));
        // Recorded inputs make it a genuine resume: the chain stays and the
        // boundary no longer applies to it.
        crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::CollectInputs,
                chain: "mainnet".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        let status = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(status["initial_chain"], "mainnet");
        assert!(status["initial_chain_superseded"].is_null());
        let error = svc
            .record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: None,
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "private".into(),
                url: Some("https://example.invalid/secret-test-key".into()),
                urls: vec![],
                chain: Some("mainnet".into()),
            }))
            .await
            .unwrap_err();
        assert!(
            !error.message.contains("can be added after onboarding"),
            "{}",
            error.message
        );
    }

    /// A Safe already on chain (receipt) must steer `current` off
    /// identity_ok / configure_safe — the 13-stage cursor follows the
    /// 9-step rail.
    #[tokio::test]
    async fn a_deployed_safe_steers_current_off_identity_ok() {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.my-safe]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        assert_hermetic(&settings, dir.path());
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        store
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                chain: "mainnet".into(),
                predicted: None,
                actual: Some(
                    "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
                        .parse()
                        .unwrap(),
                ),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        let svc = Service::new(settings).await.unwrap();
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        let current = st["current"].as_str().unwrap_or("");
        assert_ne!(
            current, "identity_ok",
            "a Safe on chain must not send the host back to Option 1 / identity_ok: {st}"
        );
        let summary = st["summary"].as_str().unwrap_or("");
        assert!(
            !summary.contains("configure_safe") || summary.contains("not identity_ok"),
            "agents copy summary: {summary}"
        );
        assert!(
            st["current_stage_id"].as_str().is_some(),
            "the 13-stage cursor must name the 9-step rail: {st}"
        );
    }

    /// Work already done on the placeholder (packages, mandate proposal)
    /// must still be visible. 0x0 is not a Safe; it is also not a wipe.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn a_placeholder_with_packages_and_a_mandate_is_not_an_empty_slate() {
        use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.my-safe]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        assert_hermetic(&settings, dir.path());
        let svc = Service::new(settings).await.unwrap();

        let mut raw = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:1"));
        sign_manifest(&mut raw, VECTORS_KEY);
        let manifest = crate::packages::verify_manifest(&raw).unwrap();
        svc.inner
            .packages
            .install(
                "my-safe",
                crate::packages::registry::InstalledPackage {
                    package_id: "dialectic/usd-yield".into(),
                    version: manifest.version.clone(),
                    installed_at_unix: 1_753_000_000,
                    api_key: Some("k-test".into()),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
        let now = chrono::Utc::now().timestamp();
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .insert_proposal(&crate::indexer::MandateProposal {
                id: "test-proposal".into(),
                machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
                mandate_toml: String::new(),
                diff_json: "{}".into(),
                created_unix: now,
                expires_unix: now + 86_400,
                status: "pending".into(),
            })
            .unwrap();

        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(st["safe"].is_null(), "{st}");
        assert!(
            st["safe_note"].as_str().unwrap().contains("placeholder"),
            "{}",
            st["safe_note"]
        );
        let stages = st["stages"]
            .as_array()
            .expect("placeholder status must still carry the stage body");
        let packages = stages
            .iter()
            .find(|s| s["stage"] == "packages_ready")
            .expect("packages_ready");
        assert_eq!(packages["state"], "done", "{packages}");
        let mandate = stages
            .iter()
            .find(|s| s["stage"] == "mandate_drafted")
            .expect("mandate_drafted");
        assert_eq!(mandate["state"], "done", "{mandate}");
        let identity = stages
            .iter()
            .find(|s| s["stage"] == "identity_ok")
            .expect("identity_ok");
        let next = identity["next_action"].as_str().unwrap_or("");
        assert!(
            !next.contains("discover-module"),
            "0x0 is not a Safe to discover: {next}"
        );
        let summary = st["summary"].as_str().unwrap_or("");
        assert!(
            !summary.contains("discover-module") && !summary.contains("verify the same Safe"),
            "agents copy summary: {summary}"
        );
        assert!(
            summary.contains("setup creates one"),
            "placeholder summary must say who creates the Safe: {summary}"
        );
        assert_eq!(
            st["ask_first"]["record_with"], "record_onboarding_surface",
            "mid-rail still asks UI vs Chat; it does not replace next: {st}"
        );
    }

    /// A safe already configured on that chain with the PLACEHOLDER module
    /// is not refused: the call becomes "set the module on that block".
    /// With no module enabled nothing can be identified, so nothing is written — and the
    /// answer says so, naming the block and what enumeration needs.
    #[tokio::test]
    async fn configure_safe_sets_the_module_on_a_placeholder_block_instead_of_refusing() {
        let dir = tempfile::tempdir().unwrap();
        let url = a_network_with_no_module(1).await;
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "{url}"

[safes.mainnet-safe]
chain = "mainnet"
safe = "{safe}"
module = "0x0000000000000000000000000000000000000000"
default_context = true
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
            safe = SAFE,
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        settings.owner.token_file = dir.path().join("owner-token");
        settings.config_path = Some(dir.path().join("config.toml"));
        std::fs::write(dir.path().join("config.toml"), &toml).unwrap();
        assert_hermetic(&settings, dir.path());
        let svc = Service::new(settings).await.unwrap();
        let v = call(
            svc.configure_safe(Parameters(ConfigureSafeArgs {
                safe: SAFE.into(),
                chains: Some(vec![ConfigureSafeChain {
                    chain: "mainnet".into(),
                    rpc: None,
                    module: None,
                }]),
                apply_config: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(
            v["config"]["mode"], "module set on the existing block",
            "{v}"
        );
        assert_eq!(v["config"]["applied"], false);
        assert_eq!(v["chains"][0]["name"], "mainnet-safe");
        assert!(v["chains"][0]["module"].is_null());
        assert!(
            v["next"].as_str().unwrap().contains("still NOT identified"),
            "{v}"
        );
        // The config is byte-identical: nothing identified, nothing written.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            toml
        );
    }

    /// The setup mandate step on a fleet that already has a mandate: adding a Safe re-proposes the same document with that Safe added (perp cap carried); a preset proposal over a mandate that already governs the fleet keeps the active perp cap (`keep_active_perp_cap`).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_setup_mandate_step_keeps_the_active_perp_cap() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "5000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };
        // Signed while `demo` was the whole fleet.
        // Overlays are keyed by chain; the document governs the `demo` Safe.
        let mut active =
            crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1).expect("derives");
        active.mandate.safes = vec!["demo".into()];
        active.global.caps.max_perp_leverage = Some("3.00".into());
        offline_service(dir.path())
            .await
            .pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        let kept =
            crate::policy::g1_interview::render_perp_cap(&active.global.caps.max_perp_leverage);
        // Then a second Safe joins the fleet (add-chain wrote it into config).
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut c = s.machines["demo"].clone();
            c.safe = "0x0000000000000000000000000000000000000003"
                .parse()
                .unwrap();
            s.machines.insert("second".into(), c);
        })
        .await;
        svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
            setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
            setup_plan: None,
            chain: "mainnet".into(),
            signers: vec![SAFE.into()],
            threshold: 1,
            tier: Some("free".into()),
            preset: Some("active".into()),
            balance_anchor: Some("10000".into()),
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        }))
        .await
        .expect("records the answers");
        assert!(
            svc.pipeline().mandates.active_global().is_some(),
            "still in force"
        );

        // Add-chain: the active document governs `demo` only.
        let v = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v["generated"], true, "{v}");
        assert_eq!(v["kind"], "coverage_revision", "{v}");
        assert_eq!(
            v["owner_values"]["global.caps.max_perp_leverage"], kept,
            "{v}"
        );
        assert_eq!(
            v["owner_values"]["global.caps.per_tx"],
            crate::policy::g1_interview::interview(
                crate::policy::g1_interview::Baseline::Revision(&active),
                &["demo".to_string()]
            )
            .fields
            .iter()
            .find(|f| f.field == "global.caps.per_tx")
            .and_then(|f| f.baseline.clone())
            .expect("per_tx baseline"),
            "the recorded active preset never re-derives a signed cap: {v}"
        );
        {
            let ctx = svc.pipeline();
            ctx.indexer
                .lock()
                .unwrap()
                .set_proposal_status(v["proposal_id"].as_str().expect("proposal id"), "rejected")
                .unwrap();
        }

        // The fleet is covered: the preset proposal keeps the signed perp cap.
        active.mandate.safes = vec!["demo".into(), "second".into()];
        active.mandate.version = 5;
        svc.pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        let v = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v["generated"], true, "{v}");
        assert!(v["kind"].is_null(), "{v}");
        assert_eq!(
            v["owner_values"]["global.caps.max_perp_leverage"], kept,
            "{v}"
        );
    }

    /// Once the added network's Safe exists the page reads its setup status by that Safe alone, so the carry-over fact must ride on `batch_prerequisites.mandate` too.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn the_setup_limits_route_says_when_signed_limits_leave_this_safe_out() {
        let dir = tempfile::tempdir().unwrap();
        let first = offline_service(dir.path()).await;
        let demo = first.settings().machines["demo"].clone();
        assert_ne!(first.setup_mandate_route("demo", &demo)["uncovered"], true);
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "5000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut active =
            crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1).expect("derives");
        active.mandate.safes = vec!["demo".into()];
        first
            .pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        // The signed limits name `demo`: nothing to carry over there.
        assert_eq!(first.setup_mandate_route("demo", &demo)["uncovered"], false);
        // A network added later: its Safe exists and the signed limits
        // don't name it yet.
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut c = s.machines["demo"].clone();
            c.safe = "0x0000000000000000000000000000000000000003"
                .parse()
                .unwrap();
            s.machines.insert("second".into(), c);
        })
        .await;
        let second = svc.settings().machines["second"].clone();
        let route = svc.setup_mandate_route("second", &second);
        assert_eq!(route["uncovered"], true, "{route}");
    }

    /// `propose_global_mandate {carry_over: true}` exposes the add-network limits draft: every signed value kept, the new Safe named in `added_safes`, nothing activated; refused when nothing is uncovered.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn carry_over_exposes_the_add_network_limits_draft() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "5000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut active =
            crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1).expect("derives");
        active.mandate.safes = vec!["demo".into()];
        let carry = || crate::tools::write_tools::ProposeGlobalMandateArgs {
            based_on_proposal: None,
            carry_over: Some(true),
            expected_base: None,
            answers: Default::default(),
            profile: None,
            accept_scope_contradiction: None,
            overrides: Default::default(),
        };
        let first = offline_service(dir.path()).await;
        first
            .pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        // An owner's own pending revision (naming only `demo`).
        let own = first
            .propose_global_mandate(Parameters(
                crate::tools::write_tools::ProposeGlobalMandateArgs {
                    profile: Some(profile.clone()),
                    carry_over: None,
                    ..carry()
                },
            ))
            .await
            .unwrap();
        let own: serde_json::Value =
            serde_json::from_str(&own.content[0].as_text().unwrap().text).unwrap();
        let own_id = own["proposal_id"]
            .as_str()
            .expect("pending own revision")
            .to_string();
        // Every Safe covered: nothing to carry over.
        let refused = first
            .propose_global_mandate(Parameters(carry()))
            .await
            .unwrap_err();
        assert_eq!(
            refused.data.as_ref().unwrap()["code"],
            "nothing_uncovered",
            "{refused:?}"
        );
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut c = s.machines["demo"].clone();
            c.safe = "0x0000000000000000000000000000000000000003"
                .parse()
                .unwrap();
            s.machines.insert("second".into(), c);
        })
        .await;
        // The owner's pending revision is never superseded.
        let refused = svc
            .propose_global_mandate(Parameters(carry()))
            .await
            .unwrap_err();
        let data = refused.data.unwrap();
        assert_eq!(data["code"], "proposal_pending");
        assert_eq!(data["pending_id"], own_id.as_str());
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .set_proposal_status(&own_id, "rejected")
            .unwrap();
        // Through the owner console, the draft records its origin.
        let r = svc
            .propose_owner_mandate(Parameters(carry()))
            .await
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(v["origin"], "owner_console", "{v}");
        // Asked again, the pending carry-over is returned, not replaced.
        let again = svc
            .propose_global_mandate(Parameters(carry()))
            .await
            .unwrap();
        let again: serde_json::Value =
            serde_json::from_str(&again.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(again["reused"], true, "{again}");
        assert_eq!(again["proposal_id"], v["proposal_id"], "{again}");
        assert_eq!(again["added_safes"][0]["name"], "second", "{again}");
        assert_eq!(v["generated"], true, "{v}");
        assert_eq!(v["kind"], "coverage_revision", "{v}");
        assert_eq!(v["carried_over"], true, "{v}");
        assert_eq!(v["added_safes"][0]["name"], "second", "{v}");
        assert_eq!(v["added_safes"][0]["chain_id"], 1, "{v}");
        assert_eq!(
            v["added_safes"][0]["address"], "0x0000000000000000000000000000000000000003",
            "{v}"
        );
        assert!(v["proposal_id"].is_string(), "{v}");
        // A draft only: the signed document is still the one in force.
        assert_eq!(
            svc.pipeline()
                .mandates
                .active_global()
                .unwrap()
                .mandate
                .safes,
            vec!["demo".to_string()]
        );
        // carry_over takes nothing else.
        let mut mixed = carry();
        mixed.answers.insert("x".into(), "y".into());
        let refused = svc
            .propose_global_mandate(Parameters(mixed))
            .await
            .unwrap_err();
        assert_eq!(refused.data.as_ref().unwrap()["code"], "carry_over_alone");
    }

    /// An add-chain run whose wizard did not re-ask the preset still drafts the coverage revision (it needs neither the preset nor the anchor) instead of stalling.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn add_chain_without_recorded_preset_drafts_the_coverage_revision() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "5000".into(),
            risk: crate::policy::profile::RiskTier::Cautious,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut active =
            crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1).expect("derives");
        active.mandate.safes = vec!["demo".into()];
        offline_service(dir.path())
            .await
            .pipeline()
            .mandates
            .activate_global(&active)
            .expect("activates");
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            let mut c = s.machines["demo"].clone();
            c.safe = "0x0000000000000000000000000000000000000003"
                .parse()
                .unwrap();
            s.machines.insert("second".into(), c);
        })
        .await;
        svc.record_quick_setup_inputs(Parameters(RecordQuickSetupInputsArgs {
            setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
            setup_plan: None,
            chain: "mainnet".into(),
            signers: vec![SAFE.into()],
            threshold: 1,
            tier: Some("free".into()),
            preset: None,
            balance_anchor: None,
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        }))
        .await
        .expect("records the D3-only shape");
        let v = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v["generated"], true, "{v}");
        assert_eq!(v["kind"], "coverage_revision", "{v}");
        // The pending-proposal sanctity check still comes first.
        let again = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(again["generated"], false, "{again}");
        assert_eq!(again["pending_id"], v["proposal_id"], "{again}");
    }

    /// Phase C's generation reads the recorded answers through the one proposal construction, and every direction below is separately losable: the happy arm proves the not-supersede check cannot pass by never proposing; the column direction proves the receipt froze no debt answer end-to-end.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn phase_c_generates_the_mandate_from_the_recorded_answers() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let record = |preset: Option<&str>, anchor: Option<&str>| RecordQuickSetupInputsArgs {
            setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
            setup_plan: None,
            chain: "mainnet".into(),
            signers: vec![SAFE.into()],
            threshold: 1,
            tier: Some("free".into()),
            preset: preset.map(String::from),
            balance_anchor: anchor.map(String::from),
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        };
        let reject = |svc: &Service, id: &serde_json::Value| {
            let ctx = svc.pipeline();
            let guard = ctx.indexer.lock().unwrap();
            guard
                .set_proposal_status(id.as_str().expect("proposal id"), "rejected")
                .unwrap();
        };

        // Never-asked refuses: the card's preselection is a selection the user confirms, not machine license.
        svc.record_quick_setup_inputs(Parameters(record(None, None)))
            .await
            .expect("records the D3-only shape");
        let v = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v["generated"], false, "{v}");
        let never = v["never_asked"].to_string();
        assert!(
            never.contains("preset") && never.contains("balance_anchor"),
            "the refusal names each never-asked answer: {v}"
        );
        assert!(
            v["why"].as_str().unwrap().contains("not license"),
            "the refusal carries the ruling phrase: {v}"
        );

        // Happy arm: no pending proposal + recorded answers -> the drive does propose, and the silent debt answer resolves through the CAUTIOUS column.
        svc.record_quick_setup_inputs(Parameters(record(Some("cautious"), Some("10000"))))
            .await
            .expect("re-records with the gather answers");
        let v1 = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v1["generated"], true, "{v1}");
        assert_eq!(
            v1["owner_values"]["global.scope.allow_debt_positions"], "no",
            "silence resolves through the cautious column at proposal time: {v1}"
        );
        let per_tx_1 = v1["owner_values"]["global.caps.per_tx"]
            .as_str()
            .expect("per_tx derived")
            .to_string();
        assert!(
            per_tx_1.starts_with("1000"),
            "10% of the recorded 10000 anchor: {per_tx_1}"
        );
        assert!(
            v1["provenance"]["intent"]
                .as_str()
                .unwrap()
                .contains("yield"),
            "the unasked profile fields carry provenance: {v1}"
        );

        // Idempotency: a pending proposal is never superseded by the corridor.
        let v2 = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v2["generated"], false, "{v2}");
        assert_eq!(
            v2["pending_id"], v1["proposal_id"],
            "the corridor left the owner's pending proposal alone: {v2}"
        );

        // Column direction: the receipt froze no debt answer; same silence, re-recorded preset -> the second proposal follows the active column.
        reject(&svc, &v1["proposal_id"]);
        svc.record_quick_setup_inputs(Parameters(record(Some("active"), Some("10000"))))
            .await
            .expect("re-records the active preset");
        let v3 = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v3["generated"], true, "{v3}");
        assert_eq!(
            v3["owner_values"]["global.scope.allow_debt_positions"], "yes",
            "the column answers at proposal time, not a stored copy: {v3}"
        );

        // The anchor moves the document: a different recorded anchor gives different money cells.
        reject(&svc, &v3["proposal_id"]);
        svc.record_quick_setup_inputs(Parameters(record(Some("cautious"), Some("20000"))))
            .await
            .expect("re-records the larger anchor");
        let v4 = svc.generate_mandate_from_recorded("mainnet").await;
        assert_eq!(v4["generated"], true, "{v4}");
        assert_ne!(
            v4["owner_values"]["global.caps.per_tx"], v1["owner_values"]["global.caps.per_tx"],
            "the recorded anchor must move the document: {v4}"
        );
    }

    #[tokio::test]
    async fn record_quick_setup_inputs_validates_and_writes_the_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let bad = |chain: &str, signers: Vec<&str>, threshold: u64| RecordQuickSetupInputsArgs {
            setup_scope: Some(crate::tools::tests::fixture_setup_scope(&svc)),
            setup_plan: None,
            chain: chain.into(),
            signers: signers.into_iter().map(String::from).collect(),
            threshold,
            tier: None,
            preset: None,
            balance_anchor: None,
            allow_debt: None,
            module_cooldown_seconds: None,
            style: None,
        };
        for (args, needle) in [
            (
                bad("nochain", vec![SAFE], 1),
                "has no verified network profile",
            ),
            (bad("mainnet", vec![], 1), "at least one signer"),
            (bad("mainnet", vec![SAFE, SAFE], 1), "listed twice"),
            (bad("mainnet", vec![SAFE], 2), "threshold must be 1..=1"),
            (bad("mainnet", vec![SAFE], 0), "threshold must be 1..=1"),
            (
                bad(
                    "mainnet",
                    vec!["0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266"],
                    1,
                ),
                "checksum",
            ),
        ] {
            let e = call(svc.record_quick_setup_inputs(Parameters(args)).await)
                .await
                .unwrap_err();
            assert!(e.message.contains(needle), "{needle}: {}", e.message);
        }
        let v = call(
            svc.record_quick_setup_inputs(Parameters(bad("mainnet", vec![SAFE], 1)))
                .await,
        )
        .await
        .unwrap();
        assert_eq!(v["recorded"]["threshold"], 1);
        assert_eq!(v["recorded"]["signers"][0], SAFE);
        // The wait is still open here, so the next answer names the run.
        assert!(
            v["next"]
                .as_str()
                .unwrap()
                .contains("follow that answer's next"),
            "{}",
            v["next"]
        );
        // Spec 5: the shell form rides as command_alternative; `next` names the tool.
        assert!(
            v["command_alternative"]
                .as_str()
                .unwrap()
                .contains("orbit-mcp quick-setup --chain mainnet"),
            "{}",
            v["command_alternative"]
        );
        // This fixture has a real Safe on mainnet (`offline_service` writes `[safes.demo] safe = 0x…0001`): the existing-Safe case.
        // The `next` is kept: this tool is only reached once the user has declared Option 1, and re-running is how quick setup resumes.
        // A second Safe on one chain is an intended use (segregated portfolios), so this states facts and stops.
        let line = v["deploys_a_new_safe"]
            .as_str()
            .expect("a chain with a configured Safe must say so");
        assert!(line.contains("NEW Safe"), "{line}");
        assert!(line.contains("[safes.demo]"), "names the block: {line}");
        assert!(
            !line.contains('?'),
            "facts, not a challenge — Ale declined the refusal: {line}"
        );
        // The receipt is where the runner reads it: Orbit's state dir.
        let store = crate::onboard::quick_setup::Store::new(dir.path().join("quick-setup"));
        let r = store
            .get(
                "mainnet",
                crate::onboard::quick_setup::QuickSetupState::CollectInputs,
            )
            .unwrap()
            .expect("receipt");
        let inputs = r.inputs.expect("inputs");
        assert_eq!(inputs.threshold, 1);
        assert_eq!(inputs.signers[0].to_checksum(None), SAFE);
        // And get_onboarding_status sees it as collect_inputs DONE.
        let st = call(
            svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: None,
                chain: Some("mainnet".into()),
            }))
            .await,
        )
        .await
        .unwrap();
        let step = &st["quick_setup"]["mainnet"]["steps"][0];
        assert_eq!(step["state"], "collect_inputs", "{st}");
        assert_eq!(step["verdict"], "done", "{st}");
    }
}

/// Owner-added targets: flag-gated store, three tools, audit with the
/// address in full, and nothing live.
mod owner_targets_tools {
    use super::*;

    async fn call(r: Result<CallToolResult, McpError>) -> Result<serde_json::Value, McpError> {
        let r = r?;
        let text = r.content[0].as_text().unwrap().text.clone();
        Ok(serde_json::from_str(&text).unwrap())
    }

    fn add_args(label: &str) -> AddOwnerTargetArgs {
        AddOwnerTargetArgs {
            machine: Some("demo".into()),
            label: label.into(),
            recipient: "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266".into(),
            kind: "erc20".into(),
            token: Some("0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into()),
            added_via: Some("console".into()),
        }
    }

    #[tokio::test]
    async fn with_the_flag_off_the_store_lists_and_add_refuses_naming_the_flag() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let v = call(
            svc.list_owner_targets(Parameters(OwnerTargetArgs {
                machine: None,
                label: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(v["enabled"], false);
        assert_eq!(v["count"], 0);
        assert!(v["flag_note"].as_str().unwrap().contains("DISABLED"));
        let e = svc
            .add_owner_target(Parameters(add_args("Binance")))
            .await
            .unwrap_err();
        assert!(e.message.contains("DISABLED"), "{}", e.message);
        assert!(e.message.contains("nothing was recorded"), "{}", e.message);
        assert!(!dir.path().join("owner_targets.toml").exists());
    }

    #[tokio::test]
    async fn with_the_flag_on_a_target_is_recorded_listed_audited_in_full_and_removable() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut s = svc.inner.settings.write().unwrap();
            s.owner_targets.enabled = true;
        }
        let v = call(svc.add_owner_target(Parameters(add_args("Binance"))).await)
            .await
            .unwrap();
        assert_eq!(v["live"], false);
        assert_eq!(v["recorded"]["label"], "Binance");
        assert_eq!(
            v["recorded"]["recipient"],
            "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266"
        );
        let v = call(
            svc.list_owner_targets(Parameters(OwnerTargetArgs {
                machine: None,
                label: None,
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["count"], 1);
        assert_eq!(v["targets"][0]["label"], "Binance");
        // The audit log names the recipient IN FULL (write build).
        #[cfg(feature = "write")]
        {
            let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
            assert!(audit.contains("owner_target_added"), "{audit}");
            assert!(
                audit.contains("0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"),
                "full checksummed address in the audit line: {audit}"
            );
        }
        // Refusals at the boundary travel verbatim.
        let mut bad = add_args("Lower");
        bad.recipient = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266".into();
        let e = svc.add_owner_target(Parameters(bad)).await.unwrap_err();
        assert!(e.message.contains("checksum case"), "{}", e.message);
        let mut me = add_args("Self");
        me.recipient = "0x0000000000000000000000000000000000000001".into();
        let e = svc.add_owner_target(Parameters(me)).await.unwrap_err();
        assert!(e.message.contains("is the Safe itself"), "{}", e.message);
        let v = call(
            svc.remove_owner_target(Parameters(OwnerTargetArgs {
                machine: None,
                label: Some("Binance".into()),
            }))
            .await,
        )
        .await
        .unwrap();
        assert_eq!(v["removed"]["label"], "Binance");
        let v = call(
            svc.remove_owner_target(Parameters(OwnerTargetArgs {
                machine: None,
                label: Some("Binance".into()),
            }))
            .await,
        )
        .await
        .unwrap();
        assert!(v["removed"].is_null());
        assert!(v["note"].as_str().unwrap().contains("nothing to remove"));
    }
}

/// `get_billing_status`: the curator's picture passed through, Orbit's
/// provenance around it, and the safe-binding fact stated — never a key.
mod cc177_billing_status {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

    async fn call(svc: &Service, args: serde_json::Value) -> Result<serde_json::Value, McpError> {
        let args: BillingStatusArgs = serde_json::from_value(args).unwrap();
        let r = svc.get_billing_status(Parameters(args)).await?;
        let text = r.content[0].as_text().unwrap().text.clone();
        Ok(serde_json::from_str(&text).unwrap())
    }

    /// A one-shot curator: answers ONE request with `status_line` + `body`
    /// and hands back the raw request so the test can see the bearer.
    async fn curator_once(
        status_line: &'static str,
        body: String,
    ) -> (u16, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut sock, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = format!(
                "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        (port, h)
    }

    /// Install a feed-bearing package for `demo` pointing at `endpoint`,
    /// with or without a per-record key.
    fn install_feed_package(svc: &Service, endpoint: &str, api_key: Option<&str>) {
        let mut v = demo_manifest("dialectic/usd-yield", Some(endpoint));
        let chain = v["chains"]["8453"].take();
        v["chains"] = serde_json::json!({ "1": chain });
        v["metadata"]["chains"] = serde_json::json!([1]);
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: api_key.map(String::from),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
    }

    /// The owner page asks for the billing status and a quote together: a status read that meets a collection or reconciliation in progress answers the last known picture with a typed `in_progress` flag instead of failing; it persists nothing, and a collection still cannot run beside it.
    #[tokio::test]
    async fn a_status_read_during_a_collection_answers_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let picture = serde_json::json!({"safe":safe,"layers":[]});
        let (port, request) = curator_once("200 OK", picture.to_string()).await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, Some("dlk_busy_fixture"));
        let state = svc.settings().state_dir();
        let pending = crate::onboard::paid_progress::Progress {
            safe,
            curator: "dialectic".into(),
            endpoint: endpoint.clone(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: 2,
            state: "pending".into(),
            tx_hash: Some(format!("0x{}", "22".repeat(32))),
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 3,
            renewal_period: None,
            paid_at: None,
        };
        crate::onboard::paid_progress::save(&state, &pending).unwrap();
        // A collection holds the lock.
        let _collection =
            crate::watchdog_runtime::StartupLock::acquire(&state.join("subscription-collection"))
                .unwrap();
        // The default (reconciling) read does not fail…
        let body = call(&svc, serde_json::json!({"safe":"demo"}))
            .await
            .unwrap();
        assert_eq!(body["in_progress"], true, "{body}");
        assert_eq!(body["curators"][0]["billing"], picture);
        // …reconciles nothing and saves nothing…
        let raw = request.await.unwrap();
        assert!(raw.starts_with("GET /v1/billing_status "), "{raw}");
        let saved =
            crate::onboard::paid_progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
        assert_eq!(
            serde_json::to_value(saved).unwrap(),
            serde_json::to_value(pending).unwrap()
        );
        // …and a second collection is still refused, with a typed code.
        let err = svc
            .check_now(Parameters(CheckNowArgs {
                machine: Some("demo".into()),
                tier: "pro".into(),
                payment: Some(crate::onboard::subscription_consent::Reference {
                    payer: crate::onboard::subscription_consent::Payer {
                        safe: "demo".into(),
                        chain: "base".into(),
                        chain_id: 8453,
                        safe_address: safe,
                        module_address: alloy::primitives::Address::ZERO,
                    },
                    quote_digest: "0x00".into(),
                }),
            }))
            .await
            .unwrap_err();
        assert_eq!(
            err.data.as_ref().unwrap()["code"],
            "subscription_busy",
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn passive_billing_read_keeps_pending_progress_and_only_gets_status() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let picture = serde_json::json!({"safe":safe,"layers":[]});
        let (port, request) = curator_once("200 OK", picture.to_string()).await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, Some("dlk_passive_fixture"));
        let state = svc.settings().state_dir();
        crate::onboard::subscribe::record(
            &state,
            &crate::onboard::subscribe::SubscribeConfirm {
                confirmed: true,
                tier: "pro".into(),
                recorded_unix: 1,
            },
        )
        .unwrap();
        let pending = crate::onboard::paid_progress::Progress {
            safe,
            curator: "dialectic".into(),
            endpoint: endpoint.clone(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: 2,
            state: "pending".into(),
            tx_hash: Some(format!("0x{}", "11".repeat(32))),
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 3,
            renewal_period: None,
            paid_at: None,
        };
        crate::onboard::paid_progress::save(&state, &pending).unwrap();
        // Passive reads also remain available while a payment process holds
        // its mutation lock; no competing progress-file write is attempted.
        let _lock =
            crate::watchdog_runtime::StartupLock::acquire(&state.join("subscription-collection"))
                .unwrap();
        let body = call(
            &svc,
            serde_json::json!({"safe":"demo","refresh_index":false}),
        )
        .await
        .unwrap();
        let raw = request.await.unwrap();
        assert!(raw.starts_with("GET /v1/billing_status "), "{raw}");
        assert_eq!(body["curators"][0]["billing"], picture);
        assert!(body["curators"][0]["index_reconciliation"].is_null());
        assert_eq!(body["refresh_index"], false);
        assert!(
            body["payment_history_coverage"]
                .as_str()
                .unwrap()
                .contains("not available")
        );
        let saved =
            crate::onboard::paid_progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
        assert_eq!(
            serde_json::to_value(saved).unwrap(),
            serde_json::to_value(pending).unwrap()
        );
        assert!(!body.to_string().contains("dlk_passive_fixture"));
    }

    #[tokio::test]
    async fn no_feed_package_is_an_explicit_note_not_a_blank() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let v = call(&svc, serde_json::json!({})).await.unwrap();
        assert_eq!(v["safe"], "demo");
        assert_eq!(
            v["safe_address"],
            "0x0000000000000000000000000000000000000001"
        );
        assert_eq!(v["curators"].as_array().unwrap().len(), 0);
        assert_eq!(
            v["note"],
            "no feed-bearing package is installed for this safe, so there is no curator to ask \
             about billing"
        );
    }

    #[tokio::test]
    async fn a_record_key_reads_the_curator_and_the_binding_match_is_stated() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let picture = serde_json::json!({
            "subscriber": "sub-1", "mode": "onchain", "payment_judging": true,
            "safe": "0x0000000000000000000000000000000000000001",
            "effective_tier": {"id": "basic", "rank": 1, "paid_rank": 1, "granted_rank": 0},
            "layers": [{"tier": "basic", "rank": 1, "state": "current", "entitled": true}],
        });
        let (port, req) = curator_once("200 OK", picture.to_string()).await;
        install_feed_package(
            &svc,
            &format!("http://127.0.0.1:{port}"),
            Some("dlk_record_key"),
        );
        let v = call(&svc, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["curator"], "dialectic");
        assert_eq!(c["endpoint"], format!("http://127.0.0.1:{port}"));
        assert_eq!(c["key_source"], "package_record");
        assert_eq!(c["read"], "reported");
        assert_eq!(c["billing"], picture, "the curator's picture, verbatim");
        assert_eq!(c["safe_binding"]["matches"], true);
        // The request carried the bearer; the OUTPUT never does.
        let raw = req.await.unwrap();
        assert!(raw.contains("GET /v1/billing_status HTTP/1.1"), "{raw}");
        assert!(
            raw.contains("authorization: Bearer dlk_record_key"),
            "{raw}"
        );
        assert!(!v.to_string().contains("dlk_record_key"), "{v}");
    }

    #[tokio::test]
    async fn a_curator_store_key_is_disclosed_as_safe_blind_and_a_binding_mismatch_is_stated() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // The picture is bound to ANOTHER safe on the curator's side.
        let picture = serde_json::json!({
            "subscriber": "sub-2", "mode": "onchain",
            "safe": "0x00000000000000000000000000000000000000AA",
            "layers": [{"tier": "pro", "state": "current"}],
        });
        let (port, _req) = curator_once("200 OK", picture.to_string()).await;
        install_feed_package(&svc, &format!("http://127.0.0.1:{port}"), None);
        svc.inner
            .credentials
            .store("dialectic", "dlk_store_key", "validated-in-test", 0, None)
            .unwrap();
        let v = call(&svc, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["key_source"], "curator_store");
        assert!(
            c["key_scope"]
                .as_str()
                .unwrap()
                .contains("not verified as THIS safe's"),
            "{c}"
        );
        assert_eq!(c["read"], "reported");
        assert_eq!(c["safe_binding"]["matches"], false);
        assert_eq!(
            c["safe_binding"]["note"],
            "the key on file is bound to 0x00000000000000000000000000000000000000AA, not \
             0x0000000000000000000000000000000000000001 — this picture belongs to that safe, \
             not this one"
        );
        assert!(!v.to_string().contains("dlk_store_key"), "{v}");
    }

    #[tokio::test]
    async fn a_store_key_wins_over_a_leftover_package_record_key() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let picture = serde_json::json!({
            "subscriber": "sub-3", "mode": "onchain",
            "safe": "0x0000000000000000000000000000000000000001",
            "layers": [{"tier": "basic", "state": "current"}],
        });
        let (port, req) = curator_once("200 OK", picture.to_string()).await;
        install_feed_package(
            &svc,
            &format!("http://127.0.0.1:{port}"),
            Some("dlk_leftover_record"),
        );
        svc.inner
            .credentials
            .store("dialectic", "dlk_store_wins", "validated-in-test", 0, None)
            .unwrap();
        let v = call(&svc, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["key_source"], "curator_store");
        let raw = req.await.unwrap();
        assert!(
            raw.contains("authorization: Bearer dlk_store_wins"),
            "{raw}"
        );
        assert!(!raw.contains("dlk_leftover_record"), "{raw}");
        assert!(!v.to_string().contains("dlk_"), "{v}");
    }

    /// Install a package for `demo` whose manifest declares `feed` (or no
    /// feed at all), curated by `curator`.
    fn install_package_for(svc: &Service, feed: Option<&str>, record_key: Option<&str>) {
        let mut v = demo_manifest("dialectic/usd-yield", feed);
        let chain = v["chains"]["8453"].take();
        v["chains"] = serde_json::json!({ "1": chain });
        v["metadata"]["chains"] = serde_json::json!([1]);
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: record_key.map(String::from),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
    }

    fn demo_safe() -> alloy::primitives::Address {
        "0x0000000000000000000000000000000000000001"
            .parse()
            .unwrap()
    }

    /// A listener that records whether anything connected within `ms`.
    async fn watch_for_a_request(ms: u64) -> (u16, tokio::task::JoinHandle<Option<String>>) {
        use tokio::io::AsyncReadExt;
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            match tokio::time::timeout(std::time::Duration::from_millis(ms), l.accept()).await {
                Ok(Ok((mut sock, _))) => {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    Some(String::from_utf8_lossy(&buf[..n]).to_string())
                }
                _ => None,
            }
        });
        (port, h)
    }

    /// A key accepted at this billing origin is sent there.
    #[tokio::test]
    async fn a_key_accepted_at_the_billing_origin_is_sent_there() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let picture = serde_json::json!({
            "subscriber": "s", "mode": "onchain",
            "safe": "0x0000000000000000000000000000000000000001", "layers": [],
        });
        let (port, req) = curator_once("200 OK", picture.to_string()).await;
        let origin = format!("http://127.0.0.1:{port}");
        install_package_for(&svc, Some(&origin), None);
        svc.inner
            .credentials
            .store(
                "dialectic",
                "dlk_same_origin",
                &format!("{origin}/v1/register"),
                0,
                Some(demo_safe()),
            )
            .unwrap();
        let v = call(
            &svc,
            serde_json::json!({ "safe": "demo", "refresh_index": false }),
        )
        .await
        .unwrap();
        assert_eq!(v["curators"][0]["read"], "reported", "{v}");
        let raw = req.await.unwrap();
        assert!(
            raw.contains("authorization: Bearer dlk_same_origin"),
            "{raw}"
        );
    }

    /// A key accepted elsewhere is not sent to this billing endpoint; nothing is asked, and the entry says so plainly with the next step.
    #[tokio::test]
    async fn a_key_for_another_origin_is_not_sent_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let (port, seen) = watch_for_a_request(400).await;
        install_package_for(&svc, Some(&format!("http://127.0.0.1:{port}")), None);
        svc.inner
            .credentials
            .store(
                "dialectic",
                "dlk_elsewhere",
                "https://feed.dialectic.com/v1/register",
                0,
                Some(demo_safe()),
            )
            .unwrap();
        let v = call(
            &svc,
            serde_json::json!({ "safe": "demo", "refresh_index": false }),
        )
        .await
        .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["read"], "key_not_for_this_endpoint", "{v}");
        assert_eq!(
            c["note"],
            serde_json::json!(crate::key_scope::key_not_for_this_endpoint(
                "dialectic",
                Some(&format!("{:?}", demo_safe()))
            ))
        );
        assert!(
            seen.await.unwrap().is_none(),
            "the billing endpoint was contacted"
        );
        assert!(!v.to_string().contains("dlk_"), "{v}");
    }

    /// The feed poller built for an installed package holds this Safe's stored key, which was issued for another address: the gate sends none, the feed answers 401, and the poller says so in the same plain words as billing, naming this curator and Safe.
    #[tokio::test]
    async fn the_poller_explains_a_stored_key_it_withheld() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let (port, req) =
            curator_once("401 Unauthorized", r#"{"error":"unauthorized"}"#.into()).await;
        install_package_for(&svc, Some(&format!("http://127.0.0.1:{port}")), None);
        svc.inner
            .credentials
            .store(
                "dialectic",
                "dlk_elsewhere",
                "https://feed.dialectic.com/v1/register",
                0,
                Some(demo_safe()),
            )
            .unwrap();
        let pkg = svc.inner.packages.list("demo").unwrap().remove(0);
        let client = crate::tools::feed_client_for(1, &pkg, &svc.inner.credentials, demo_safe())
            .expect("the package serves a feed on chain 1");
        let cache = crate::feed::FeedCache::new();
        let err = client.poll_feed("demo", &cache).await.unwrap_err();
        let notice = crate::key_scope::key_not_for_this_feed(
            "dialectic",
            Some(&format!("{:?}", demo_safe())),
        );
        assert!(err.to_string().contains(&notice), "{err}");
        assert!(!err.to_string().contains("bad or missing key"), "{err}");
        let raw = req.await.unwrap().to_ascii_lowercase();
        assert!(!raw.contains("authorization"), "the key went out: {raw}");
        assert!(!raw.contains("dlk_"), "{raw}");
    }

    /// Never in cleartext: a billing endpoint on plain http (not loopback) gets no key, even the package record's own.
    #[tokio::test]
    async fn a_plain_http_billing_endpoint_gets_no_key() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        install_package_for(
            &svc,
            Some("http://billing.example.invalid"),
            Some("dlk_cleartext"),
        );
        let v = call(
            &svc,
            serde_json::json!({ "safe": "demo", "refresh_index": false }),
        )
        .await
        .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["read"], "key_not_for_this_endpoint", "{v}");
        assert!(!v.to_string().contains("dlk_"), "{v}");
    }

    /// With no feed declared, the billing host comes from this curator's own credential, never from another curator's that happens to sort first.
    #[tokio::test]
    async fn another_curators_host_never_receives_this_curators_key() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let (acme_port, acme_seen) = watch_for_a_request(600).await;
        let picture = serde_json::json!({
            "subscriber": "s", "mode": "onchain",
            "safe": "0x0000000000000000000000000000000000000001", "layers": [],
        });
        let (own_port, own_req) = curator_once("200 OK", picture.to_string()).await;
        install_package_for(&svc, None, None);
        // `acme` sorts before `dialectic`.
        svc.inner
            .credentials
            .store(
                "acme",
                "acme_key",
                &format!("http://127.0.0.1:{acme_port}/v1/register"),
                0,
                Some(demo_safe()),
            )
            .unwrap();
        svc.inner
            .credentials
            .store(
                "dialectic",
                "dlk_own",
                &format!("http://127.0.0.1:{own_port}/v1/register"),
                0,
                Some(demo_safe()),
            )
            .unwrap();
        let v = call(
            &svc,
            serde_json::json!({ "safe": "demo", "refresh_index": false }),
        )
        .await
        .unwrap();
        assert_eq!(v["curators"][0]["read"], "reported", "{v}");
        assert!(
            acme_seen.await.unwrap().is_none(),
            "acme's host was contacted"
        );
        let raw = own_req.await.unwrap();
        assert!(raw.contains("authorization: Bearer dlk_own"), "{raw}");
        assert_eq!(
            crate::tools::read_tools::billing_endpoint_for(
                &svc.inner.credentials,
                "dialectic",
                demo_safe()
            ),
            format!("http://127.0.0.1:{own_port}")
        );
    }

    #[tokio::test]
    async fn no_key_asks_nothing_and_says_how_to_register_one() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        // A dead endpoint: if the tool asked anyway, this would be
        // `unanswered`, not `no_key`.
        install_feed_package(&svc, "http://127.0.0.1:1", None);
        let v = call(&svc, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["read"], "no_key");
        assert!(c["key_source"].is_null());
        assert_eq!(
            c["note"],
            "no curator key for this safe: nothing was asked. Register one with `orbit-mcp \
             register-api-key --curator dialectic --safe 0x0000000000000000000000000000000000000001` \
             — the USER types it into their own terminal"
        );
    }

    #[tokio::test]
    async fn a_refused_key_carries_the_curators_words_and_a_dead_curator_is_unanswered() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let (port, _req) =
            curator_once("401 Unauthorized", r#"{"error":"unknown_key"}"#.into()).await;
        install_feed_package(&svc, &format!("http://127.0.0.1:{port}"), Some("dlk_bad"));
        let v = call(&svc, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["read"], "refused");
        assert_eq!(c["http_status"], 401);
        assert_eq!(c["curator_says"], r#"{"error":"unknown_key"}"#);

        let dir2 = tempfile::tempdir().unwrap();
        let svc2 = offline_service(dir2.path()).await;
        install_feed_package(&svc2, "http://127.0.0.1:1", Some("dlk_any"));
        let v = call(&svc2, serde_json::json!({ "safe": "demo" }))
            .await
            .unwrap();
        let c = &v["curators"][0];
        assert_eq!(c["read"], "unanswered");
        assert!(
            c["note"].as_str().unwrap().starts_with(
                "could not reach the curator at http://127.0.0.1:1/v1/billing_status: "
            ),
            "{c}"
        );
    }
}

/// `check_now` requires `tier`, POSTs it, and surfaces `collect.outcome`.
/// If Pro approval is already on-chain, do not re-approve; just poke `tier=pro`.
mod cc86_check_now {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

    fn signed_pricing() -> serde_json::Value {
        let mut v = serde_json::json!({"schema_version":"1","curator":{"id":"dialectic","pubkey":crate::packages::test_support::VECTORS_ADDR},"tiers":[
            {"id":"free","rank":0},
            {"id":"basic","rank":1,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000003","amount":"0.002","period_s":120,"grace_s":30}]},
            {"id":"pro","rank":2,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x0000000000000000000000000000000000000004","amount":"0.02","period_s":120,"grace_s":30}]}
        ]});
        crate::packages::test_support::signed_catalog_fixture(
            &mut v,
            "makina-package-catalog/1/catalog",
        );
        v
    }

    /// A quote asked while a status read or a collection briefly holds the subscription lock waits for it and then answers, instead of failing on the owner page.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_quote_waits_for_a_brief_collection_instead_of_failing() {
        let pricing = signed_pricing();
        let app = axum::Router::new()
            .route("/v1/catalog", axum::routing::get(move || {
                let pricing = pricing.clone();
                async move { axum::Json(pricing) }
            }))
            .route("/", axum::routing::post(|axum::Json(rpc):axum::Json<serde_json::Value>| async move {
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        // A collection holds the lock for a moment.
        let held = crate::onboard::subscription_consent::lock(&svc.settings().state_dir()).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
            drop(held);
        });
        let quote = svc
            .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                machine: Some("demo".into()),
                tier: Some("basic".into()),
            }))
            .await
            .expect("the quote waits for the lock instead of failing");
        let quote: serde_json::Value =
            serde_json::from_str(&quote.content[0].as_text().unwrap().text).unwrap();
        assert!(!quote["quote"].is_null(), "{quote}");
        release.join().unwrap();
        server.abort();
    }

    #[cfg(feature = "write")]
    /// A local curator that always reports the pro period due, plus the signed catalog and Base RPC. Returns its endpoint, a counter of collection requests, and the server task.
    async fn due_curator(
        safe: alloy::primitives::Address,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        due_curator_reporting(safe, "current").await
    }

    #[cfg(feature = "write")]
    /// [`due_curator`], with the layer's state as the curator words it (`grace`: past its payment date and still on).
    async fn due_curator_reporting(
        safe: alloy::primitives::Address,
        state: &str,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let pricing = signed_pricing();
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let due = serde_json::json!({"safe": safe, "indexed_as_of": stamp(now), "layers": [{
            "tier": "pro", "state": state, "entitled": true,
            "last_payment_at": stamp(now - 200), "next_payment_due": stamp(now - 10),
            "paid_until": stamp(now + 600)}]});
        let collects = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = collects.clone();
        let app = axum::Router::new()
            .route("/v1/catalog", axum::routing::get(move || {
                let pricing = pricing.clone();
                async move { axum::Json(pricing) }
            }))
            .route("/", axum::routing::post(|axum::Json(rpc):axum::Json<serde_json::Value>| async move {
                // The paying Safe is funded (balanceOf, selector 0x70a08231), so the renewal reaches its preparation step.
                let call = rpc["params"][0]["input"].as_str().or_else(|| rpc["params"][0]["data"].as_str()).unwrap_or("");
                let value: u64 = if call.starts_with("0x70a08231") {1_000_000_000} else {6};
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",value)}}))
            }))
            .fallback(move |uri: axum::http::Uri| {
                let body = due.clone();
                let counter = counter.clone();
                async move {
                    if uri.path().ends_with("check_now") {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    axum::Json(body)
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, collects, server)
    }

    #[cfg(feature = "write")]
    /// A service on `dir` (a fresh one is a restart) paying `endpoint` on
    /// Base, with a signed pro renewal consent.
    async fn renewal_service(dir: &std::path::Path, endpoint: &str) -> Service {
        let svc = offline_service(dir).await;
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        install_feed_package(&svc, endpoint, Some("dlk_record_key"));
        if svc.pipeline().mandates.active_global().is_none() {
            let profile = crate::policy::profile::Profile {
                intent: crate::policy::profile::Intent::Yield,
                assets: vec![],
                intended_deposit: "5000".into(),
                risk: crate::policy::profile::RiskTier::Cautious,
                allow_debt: Some(false),
                no_review: false,
            };
            let mut active = crate::policy::profile::derive(&profile, vec!["mainnet".into()], 1)
                .expect("derives");
            active.mandate.safes = vec!["demo".into()];
            active.global.auto_renew = Some(crate::policy::global::AutoRenew {
                tier: "pro".into(),
                max_price_per_period: "20.00".into(),
            });
            svc.pipeline()
                .mandates
                .activate_global(&active)
                .expect("activates");
        }
        svc
    }

    #[cfg(feature = "write")]
    async fn renewal_harness(
        dir: &std::path::Path,
    ) -> (
        Service,
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let safe = offline_service(dir).await.machine_cfg("demo").unwrap().safe;
        let (endpoint, collects, server) = due_curator(safe).await;
        let svc = renewal_service(dir, &endpoint).await;
        (svc, endpoint, collects, server)
    }

    #[cfg(feature = "write")]
    async fn renew(svc: &Service) -> serde_json::Value {
        let r = svc
            .renew_subscription(Parameters(
                crate::tools::renewal_tools::RenewSubscriptionArgs { machine: None },
            ))
            .await
            .expect("answers");
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    #[cfg(feature = "write")]
    /// The curator can't be reached, so whether a renewal is due is unknown: `unconfirmed`, never `not_due`, and nothing is paid.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unread_plan_renews_nothing_and_says_unconfirmed() {
        let dir = tempfile::tempdir().unwrap();
        let svc = renewal_service(dir.path(), "http://127.0.0.1:9").await;
        let v = renew(&svc).await;
        assert_eq!(v["renewed"], false, "{v}");
        assert_eq!(v["status"], "unconfirmed", "{v}");
        assert_eq!(
            v["next"],
            crate::tools::renewal_tools::UNCONFIRMED_NEXT,
            "{v}"
        );
        let c = crate::tools::renewal_watch::classify(&v);
        assert_eq!(c.0, "pending", "retried with no alarm: {c:?}");
    }

    #[cfg(feature = "write")]
    /// The curator reports a new period due right after Orbit sent a payment for this plan. Curator data only narrows: nothing is staged, approved or collected; the owner is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_curator_saying_due_right_after_a_payment_collects_nothing() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::save(
            &svc.settings().state_dir(),
            &crate::onboard::paid_progress::Progress {
                safe,
                curator: "dialectic".into(),
                endpoint: endpoint.clone(),
                tier: "pro".into(),
                confirmation_unix: now - 30,
                started_unix: now - 30,
                state: "active".into(),
                tx_hash: Some(format!("0x{}", "ab".repeat(32))),
                indexed_as_of: None,
                entitled_until: Some(now + 600),
                observed_unix: now - 30,
                renewal_period: None,
                paid_at: None,
            },
        )
        .unwrap();
        crate::onboard::paid_progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 30,
            120,
            "20000",
        )
        .unwrap();
        let v = renew(&svc).await;
        assert_eq!(v["renewed"], false, "{v}");
        // A period that already has its payment is not due; nothing to ask the owner.
        assert_eq!(v["status"], "not_due", "{v}");
        assert!(v["renews_from"].is_string(), "{v}");
        assert_eq!(
            collects.load(Ordering::SeqCst),
            0,
            "no collection was requested"
        );
        let payer = svc.subscription_payer("demo").unwrap();
        assert!(
            crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                .unwrap()
                .is_none_or(|r| r.confirmed_at.is_none()),
            "no consent was confirmed"
        );
        server.abort();
    }

    #[cfg(feature = "write")]
    /// A late payer (last send less than one period ago, but a new period has begun since the first local payment) is not asked; the count is read from disk, so a restart cannot reset it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_payer_is_not_asked_and_the_count_survives_a_restart() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let state = svc.settings().state_dir();
        let now = chrono::Utc::now().timestamp();
        // Period is 120 s. First payment 250 s ago, a late one 100 s ago:
        // two sends, three periods begun.
        crate::onboard::paid_progress::record_send(
            &state,
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 250,
            120,
            "20000",
        )
        .unwrap();
        crate::onboard::paid_progress::record_send(
            &state,
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 100,
            120,
            "20000",
        )
        .unwrap();
        crate::onboard::paid_progress::save(
            &state,
            &crate::onboard::paid_progress::Progress {
                safe,
                curator: "dialectic".into(),
                endpoint: endpoint.clone(),
                tier: "pro".into(),
                confirmation_unix: now - 100,
                started_unix: now - 100,
                state: "active".into(),
                tx_hash: Some(format!("0x{}", "ab".repeat(32))),
                indexed_as_of: None,
                entitled_until: Some(now + 600),
                observed_unix: now - 100,
                renewal_period: None,
                paid_at: None,
            },
        )
        .unwrap();
        let v = renew(&svc).await;
        assert_ne!(v["status"], "needs_owner", "a late payer is not asked: {v}");
        // A third send already on record inside the third period: a fresh
        // service on the same state (a restart) still refuses a fourth.
        crate::onboard::paid_progress::record_send(
            &state,
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 10,
            120,
            "20000",
        )
        .unwrap();
        drop(svc);
        let again = renewal_service(dir.path(), &endpoint).await;
        let v = renew(&again).await;
        // Already paid this period, counted from the record.
        assert_eq!(
            v["status"], "not_due",
            "the count, not the last-send fallback: {v}"
        );
        assert_eq!(collects.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[cfg(feature = "write")]
    /// Stage and confirm the current pro quote, as the owner would.
    async fn owner_confirmed_pro(svc: &Service) -> crate::onboard::subscription_consent::Reference {
        use crate::onboard::subscription_consent as consent;
        let quote = svc.current_subscription_quote("demo", "pro").await.unwrap();
        let state = svc.settings().state_dir();
        let _g = consent::lock(&state).unwrap();
        let now = chrono::Utc::now().timestamp();
        let review = consent::stage_locked(&state, quote.clone(), now).unwrap();
        let reference = review.quote.reference();
        consent::confirm_locked(&state, &reference, &quote, now).unwrap();
        reference
    }

    #[cfg(feature = "write")]
    fn pro_args(reference: crate::onboard::subscription_consent::Reference) -> CheckNowArgs {
        CheckNowArgs {
            machine: Some("demo".into()),
            tier: "pro".into(),
            payment: Some(reference),
        }
    }

    #[cfg(feature = "write")]
    fn corrupt_send_records(state: &std::path::Path) {
        for f in std::fs::read_dir(state.join("subscription-sends"))
            .unwrap()
            .flatten()
        {
            std::fs::write(f.path(), b"{not json").unwrap();
        }
    }

    #[cfg(feature = "write")]
    /// With no payment record the routine never pays, even when the curator says due on a short period, and asks the owner; one owner-approved payment writes the record with the confirmed period and price, and renewal is automatic from then on.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_renewal_after_updating_needs_the_owner_then_renewal_is_automatic() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let state = svc.settings().state_dir();
        let v = renew(&svc).await;
        assert_eq!(v["status"], "needs_owner", "{v}");
        assert!(
            v["reason"]
                .as_str()
                .unwrap()
                .contains("first renewal after this update needs your approval"),
            "{v}"
        );
        assert_eq!(
            collects.load(Ordering::SeqCst),
            0,
            "nothing paid without a record"
        );
        // The owner approves one payment by hand.
        let reference = owner_confirmed_pro(&svc).await;
        svc.check_now(Parameters(pro_args(reference)))
            .await
            .expect("manual payment");
        assert_eq!(collects.load(Ordering::SeqCst), 1);
        let record =
            crate::onboard::paid_progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .expect("the owner's payment wrote the record");
        assert_eq!(
            (record.period_s, record.amount_raw.as_str()),
            (120, "20000")
        );
        // From then on the routine renews at the stored period.
        let quote = svc.current_subscription_quote("demo", "pro").await.unwrap();
        assert_eq!(
            crate::onboard::auto_renew::guard_history(
                &quote,
                Some(&record),
                record.last_sent_unix + 120
            ),
            crate::onboard::auto_renew::Decision::Renew
        );
        assert!(matches!(
            crate::onboard::auto_renew::guard_history(
                &quote,
                Some(&record),
                record.last_sent_unix + 59
            ),
            crate::onboard::auto_renew::Decision::NotYet { .. }
        ));
        // The next window opens one lead (60 s of a 120 s period) early.
        assert_eq!(
            crate::onboard::auto_renew::guard_history(
                &quote,
                Some(&record),
                record.last_sent_unix + 60
            ),
            crate::onboard::auto_renew::Decision::Renew
        );
        server.abort();
    }

    #[cfg(feature = "write")]
    /// A corrupt payment record makes automatic renewal ask the owner in plain words; it never pays on a record it cannot read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_corrupt_payment_record_makes_renewal_ask() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let state = svc.settings().state_dir();
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::record_send(
            &state,
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 1_000,
            120,
            "20000",
        )
        .unwrap();
        corrupt_send_records(&state);
        let v = renew(&svc).await;
        assert_eq!(v["status"], "needs_owner", "{v}");
        assert!(
            v["reason"].as_str().unwrap().contains("cannot be read"),
            "{v}"
        );
        assert_eq!(collects.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[cfg(feature = "write")]
    /// An owner-approved manual payment still goes through on a corrupt record, and writes a fresh one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_manual_payment_proceeds_over_a_corrupt_record_and_rewrites_it() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let state = svc.settings().state_dir();
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::record_send(
            &state,
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 1_000,
            120,
            "20000",
        )
        .unwrap();
        corrupt_send_records(&state);
        let reference = owner_confirmed_pro(&svc).await;
        svc.check_now(Parameters(pro_args(reference)))
            .await
            .expect("manual payment");
        assert_eq!(
            collects.load(Ordering::SeqCst),
            1,
            "the owner's payment was requested"
        );
        let l =
            crate::onboard::paid_progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .expect("a fresh record");
        assert_eq!(l.sends, 1);
        server.abort();
    }

    #[cfg(feature = "write")]
    /// The window is re-checked under the collection lock: a send recorded after renew_subscription's early check (another renewal got there first) stops this one before anything is sent.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_automatic_collection_rechecks_the_window_under_the_lock() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let state = svc.settings().state_dir();
        let reference = owner_confirmed_pro(&svc).await;
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::record_send(
            &state,
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now,
            120,
            "20000",
        )
        .unwrap();
        let err = svc
            .check_now_with(pro_args(reference), true)
            .await
            .expect_err("a send is already recorded in this window");
        assert_eq!(err.data.as_ref().unwrap()["code"], "not_due", "{err:?}");
        assert_eq!(collects.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[cfg(feature = "write")]
    /// Two automatic collections at once give exactly one request.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_concurrent_automatic_collections_send_exactly_one() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 200,
            120,
            "20000",
        )
        .unwrap();
        let reference = owner_confirmed_pro(&svc).await;
        let (a, b) = tokio::join!(
            svc.check_now_with(pro_args(reference.clone()), true),
            svc.check_now_with(pro_args(reference), true)
        );
        assert!(a.is_ok() || b.is_ok(), "one of them ran: {a:?} {b:?}");
        assert_eq!(collects.load(Ordering::SeqCst), 1, "{a:?} {b:?}");
        server.abort();
    }

    #[cfg(feature = "write")]
    /// When the one-period approval cannot be prepared, nothing is collected, `renewed` is false, and the consent the routine staged is not left confirmed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_preparation_renews_nothing_and_leaves_nothing_confirmed() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let (svc, endpoint, collects, server) = renewal_harness(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let now = chrono::Utc::now().timestamp();
        // The owner's earlier payment, one window back (period 120 s).
        crate::onboard::paid_progress::record_send(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
            now - 200,
            120,
            "20000",
        )
        .unwrap();
        let v = renew(&svc).await;
        assert_eq!(v["renewed"], false, "{v}");
        assert_ne!(v["status"], "collection_requested", "{v}");
        // The stub's Safe is funded, so this reaches the preparation step.
        assert_eq!(v["status"], "approval_unavailable", "{v}");
        assert_eq!(collects.load(Ordering::SeqCst), 0, "{v}");
        let payer = svc.subscription_payer("demo").unwrap();
        assert!(
            crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                .unwrap()
                .is_none_or(|r| r.confirmed_at.is_none()),
            "the staged consent was withdrawn: {v}"
        );
        server.abort();
    }

    /// Once a collected payment waits for the issuer's index, the quote tool offers no new quote and get_billing_status says access is activating.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_payment_being_indexed_reads_as_activating_through_the_tools() {
        let pricing = signed_pricing();
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let unindexed = serde_json::json!({"safe": safe, "layers": []});
        let app = axum::Router::new()
            .route("/v1/catalog", axum::routing::get(move || {
                let pricing = pricing.clone();
                async move { axum::Json(pricing) }
            }))
            .route("/", axum::routing::post(|axum::Json(rpc):axum::Json<serde_json::Value>| async move {
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }))
            .fallback(move || {
                let body = unindexed.clone();
                async move { axum::Json(body) }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        install_feed_package(&svc, &endpoint, Some("dlk_record_key"));
        let present = |svc: &Service| {
            let svc = svc.clone();
            async move {
                let r = svc
                    .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                        machine: Some("demo".into()),
                        tier: Some("pro".into()),
                    }))
                    .await
                    .unwrap();
                serde_json::from_str::<serde_json::Value>(&r.content[0].as_text().unwrap().text)
                    .unwrap()
            }
        };
        let first = present(&svc).await;
        assert!(
            !first["quote"].is_null(),
            "no payment yet: a quote is offered: {first}"
        );

        // The issuer collected (a transaction on record); its index lags.
        let now = chrono::Utc::now().timestamp();
        crate::onboard::paid_progress::save(
            &svc.settings().state_dir(),
            &crate::onboard::paid_progress::Progress {
                safe,
                curator: "dialectic".into(),
                endpoint: first["quote"]["endpoint"].as_str().unwrap().to_string(),
                tier: "pro".into(),
                confirmation_unix: now,
                started_unix: now,
                state: "awaiting_index".into(),
                tx_hash: Some(format!("0x{}", "ef".repeat(32))),
                indexed_as_of: None,
                entitled_until: None,
                observed_unix: now,
                renewal_period: None,
                paid_at: None,
            },
        )
        .unwrap();

        let again = present(&svc).await;
        assert!(again["quote"].is_null(), "{again}");
        assert_eq!(again["activating"], true, "{again}");
        assert_eq!(again["next"], crate::onboard::paid_progress::ACTIVATING);

        let status = svc
            .get_billing_status(Parameters(BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: Some(false),
            }))
            .await
            .unwrap();
        let status: serde_json::Value =
            serde_json::from_str(&status.content[0].as_text().unwrap().text).unwrap();
        let curator = &status["curators"][0];
        assert_eq!(curator["access_activating"], true, "{status}");
        assert_eq!(
            curator["access_note"],
            crate::onboard::paid_progress::ACTIVATING
        );
        server.abort();
    }

    /// Presenting is idempotent: concurrent presents of the same terms, and a present after the agent confirmed, keep the confirmed review and its revision. A tier-less (display) present stages nothing and reports the review already held, so a page can adopt it.
    #[tokio::test(flavor = "multi_thread")]
    async fn presenting_again_keeps_the_confirmed_review() {
        let pricing = signed_pricing();
        let app = axum::Router::new()
            .route("/v1/catalog", axum::routing::get(move || {
                let pricing = pricing.clone();
                async move { axum::Json(pricing) }
            }))
            .route("/", axum::routing::post(|axum::Json(rpc):axum::Json<serde_json::Value>| async move {
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        #[cfg(feature = "write")]
        {
            let mut pipeline = svc.inner.pipeline.write().unwrap();
            pipeline.settings = svc.settings();
            pipeline.providers = svc.inner.providers.read().unwrap().clone();
        }
        let present = |tier: Option<&str>| {
            let svc = &svc;
            let tier = tier.map(str::to_string);
            async move {
                let r = svc
                    .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                        machine: Some("demo".into()),
                        tier,
                    }))
                    .await
                    .expect("present");
                serde_json::from_str::<serde_json::Value>(&r.content[0].as_text().unwrap().text)
                    .unwrap()
            }
        };
        let first = present(Some("basic")).await;
        svc.confirm_subscription(Parameters(
            serde_json::from_value(serde_json::json!({"tier":"basic","payment":first["payment"]}))
                .unwrap(),
        ))
        .await
        .expect("confirm");
        // Two presents at once, after the confirmation.
        let (a, b) = tokio::join!(present(Some("basic")), present(Some("basic")));
        for again in [&a, &b] {
            assert_eq!(
                again["quote"]["revision"], first["quote"]["revision"],
                "{again}"
            );
            assert_eq!(again["payment"], first["payment"], "{again}");
            assert_eq!(again["confirmed"], true, "{again}");
        }
        // A display present stages nothing and shows the held review.
        let display = present(None).await;
        assert!(display["quote"].is_null(), "{display}");
        assert_eq!(display["held_review"]["tier"], "basic", "{display}");
        assert_eq!(
            display["held_review"]["payment"], first["payment"],
            "{display}"
        );
        assert_eq!(display["held_review"]["confirmed"], true, "{display}");
        // The page adopts the held review from these exact fields (`SubscriptionQuote.held_review` in subscriptionPayment.ts, which pins the same key set); the quote itself must be there.
        assert_eq!(display["held_review"]["quote"], first["quote"], "{display}");
        let mut keys: Vec<&str> = display["held_review"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, ["confirmed", "payment", "quote", "tier"], "{display}");
        let after = present(Some("basic")).await;
        assert_eq!(after["payment"], first["payment"], "{after}");
        assert_eq!(after["confirmed"], true, "{after}");
        // A confirmation that meets the lock held by a collection is refused with the typed busy code, not bare words.
        let held = crate::onboard::subscription_consent::lock(&svc.settings().state_dir()).unwrap();
        let refused = svc
            .confirm_subscription(Parameters(
                serde_json::from_value(
                    serde_json::json!({"tier":"basic","payment":first["payment"]}),
                )
                .unwrap(),
            ))
            .await
            .expect_err("the lock is held");
        assert_eq!(
            refused.data,
            Some(serde_json::json!({"code":"subscription_busy","retry":true})),
            "{refused:?}"
        );
        drop(held);
        server.abort();
    }

    #[tokio::test]
    async fn display_quotes_preserve_valid_tier_and_existing_consent_when_other_tier_read_fails() {
        let pricing = signed_pricing();
        let catalog_reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = axum::Router::new()
            .route("/v1/catalog", axum::routing::get(move || {
                let pricing=pricing.clone(); let reads=catalog_reads.clone(); async move {
                    use axum::response::IntoResponse;
                    if reads.fetch_add(1,std::sync::atomic::Ordering::SeqCst)>=2 {
                        (axum::http::StatusCode::SERVICE_UNAVAILABLE,"temporarily unavailable").into_response()
                    } else { axum::Json(pricing).into_response() }
                }
            }))
            .route("/", axum::routing::post(|axum::Json(rpc):axum::Json<serde_json::Value>| async move {
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        let staged = svc
            .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                machine: Some("demo".into()),
                tier: Some("basic".into()),
            }))
            .await
            .unwrap();
        let staged: serde_json::Value =
            serde_json::from_str(&staged.content[0].as_text().unwrap().text).unwrap();
        let payer = svc.subscription_payer("demo").unwrap();
        let before = serde_json::to_value(
            crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                .unwrap(),
        )
        .unwrap();
        let display = svc
            .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                machine: Some("demo".into()),
                tier: None,
            }))
            .await
            .unwrap();
        let display: serde_json::Value =
            serde_json::from_str(&display.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(display["packages"].as_array().unwrap().len(), 1);
        assert_eq!(display["packages"][0]["tier"], "basic");
        assert_eq!(display["packages"][0]["endpoint"], endpoint);
        assert_eq!(display["packages"][0]["curator"], "dialectic");
        assert_eq!(display["unavailable_tiers"][0]["tier"], "pro");
        assert!(display["payment"].is_null());
        assert!(display["quote"].is_null());
        assert!(!staged["quote"].is_null());
        assert_eq!(
            before,
            serde_json::to_value(
                crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                    .unwrap()
            )
            .unwrap()
        );
        server.abort();
    }

    async fn call(
        svc: &Service,
        mut args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        // Production contract: explicit Base scope and a genuinely signed fresh
        // quote, not a fake legacy global consent record.
        let package = svc
            .inner
            .packages
            .list("demo")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let endpoint = package
            .manifest
            .chain_section(8453)
            .unwrap()
            .feed
            .as_ref()
            .unwrap()
            .endpoint
            .clone();
        {
            let mut s = svc.inner.settings.write().unwrap();
            s.machines.get_mut("demo").unwrap().chain = "base".into();
            s.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            s.packages.catalog_url = Some(format!(
                "{}/v1/catalog",
                crate::packages::catalog::feed_origin(&endpoint)
            ));
            s.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        #[cfg(feature = "write")]
        {
            // This fixture changes its payer from mainnet to Base. Keep the
            // execution snapshot consistent with the service's read snapshot,
            // as production reload does, so the shared scope guard is exercised.
            let mut pipeline = svc.inner.pipeline.write().unwrap();
            pipeline.settings = svc.settings();
            pipeline.providers = svc.inner.providers.read().unwrap().clone();
        }
        let tier = args["tier"].as_str().unwrap().to_string();
        let q = svc
            .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                machine: Some("demo".into()),
                tier: Some(tier.clone()),
            }))
            .await?;
        let body: serde_json::Value =
            serde_json::from_str(&q.content[0].as_text().unwrap().text).unwrap();
        svc.confirm_subscription(Parameters(
            serde_json::from_value(serde_json::json!({"tier":tier,"payment":body["payment"]}))
                .unwrap(),
        ))
        .await?;
        args["payment"] = body["payment"].clone();
        let args: CheckNowArgs = serde_json::from_value(args).unwrap();
        let r = svc.check_now(Parameters(args)).await?;
        let text = r.content[0].as_text().unwrap().text.clone();
        Ok(serde_json::from_str(&text).unwrap())
    }

    async fn curator_sequence(
        pictures: Vec<serde_json::Value>,
    ) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for picture in pictures {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut buf = Vec::new();
                    loop {
                        let mut chunk = [0; 4096];
                        let n = stream.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&buf[..end]);
                            let length = headers
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|n| n.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if buf.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    let raw = String::from_utf8(buf).unwrap();
                    let billing = raw.starts_with("GET /v1/billing_status")
                        || raw.starts_with("POST /v1/billing/check_now");
                    let body = if raw.starts_with("GET /v1/catalog") {
                        signed_pricing().to_string()
                    } else if billing {
                        requests.push(raw.clone());
                        picture.to_string()
                    } else {
                        let rpc: serde_json::Value =
                            serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap()).unwrap();
                        serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}).to_string()
                    };
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                    if billing {
                        break;
                    }
                }
            }
            requests
        });
        (port, server)
    }

    fn install_feed_package(svc: &Service, endpoint: &str, api_key: Option<&str>) {
        let mut v = demo_manifest("dialectic/usd-yield", Some(endpoint));
        sign_manifest(&mut v, VECTORS_KEY);
        let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
        svc.inner
            .packages
            .install(
                "demo",
                crate::packages::registry::InstalledPackage {
                    package_id: manifest.package_id.clone(),
                    version: manifest.version.clone(),
                    installed_at_unix: 0,
                    api_key: api_key.map(String::from),
                    manifest,
                    content_hash: None,
                    signed_manifest: None,
                },
            )
            .unwrap();
    }

    #[test]
    fn tier_is_required_and_only_basic_or_pro() {
        assert!(
            serde_json::from_value::<CheckNowArgs>(serde_json::json!({
                "safe": "demo"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<CheckNowArgs>(serde_json::json!({
                "safe": "demo",
                "tier": "pro"
            }))
            .is_ok()
        );
    }

    #[tokio::test]
    async fn invalid_tier_is_refused_before_any_http() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        install_feed_package(&svc, "http://127.0.0.1:1", Some("dlk_unused"));
        let err = svc
            .check_now(Parameters(CheckNowArgs {
                machine: Some("demo".into()),
                tier: "free".into(),
                payment: None,
            }))
            .await
            .expect_err("free is not a collect tier");
        let msg = err.to_string();
        assert!(msg.contains("basic") && msg.contains("pro"), "{msg}");
        assert!(!msg.contains("dlk_"), "{msg}");
    }

    #[tokio::test]
    async fn check_now_is_refused_until_spoken_confirm() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        assert!(!crate::onboard::subscribe::is_confirmed(dir.path()));
        let err = svc
            .check_now(Parameters(CheckNowArgs {
                machine: Some("demo".into()),
                tier: "pro".into(),
                payment: None,
            }))
            .await
            .expect_err("must confirm the quoted spend first");
        let msg = err.to_string();
        assert!(
            msg.contains("not confirmed") && msg.contains("present_subscription_quote"),
            "{msg}"
        );
        assert!(!msg.contains("dlk_"), "{msg}");
    }

    #[tokio::test]
    async fn basic_confirmation_does_not_authorize_pro_collection() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        crate::onboard::subscribe::record(
            &svc.settings().state_dir(),
            &crate::onboard::subscribe::SubscribeConfirm {
                confirmed: true,
                tier: "basic".into(),
                recorded_unix: 1,
            },
        )
        .unwrap();
        let err = svc
            .check_now(Parameters(CheckNowArgs {
                machine: Some("demo".into()),
                tier: "pro".into(),
                payment: None,
            }))
            .await
            .expect_err("a different tier needs new consent");
        assert!(err.to_string().contains("not confirmed"));
    }

    #[tokio::test]
    async fn grace_renewal_collects_once_and_survives_restart() {
        for persisted in [false, true] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let now = chrono::Utc::now().timestamp();
            let stamp = |n| chrono::DateTime::from_timestamp(n, 0).unwrap().to_rfc3339();
            let grace = serde_json::json!({"safe":safe,"indexed_as_of":stamp(now-180),"layers":[{
                "tier":"pro","state":"grace","entitled":true,
                "last_payment_at":stamp(now-240),"next_payment_due":stamp(now-120),"paid_until":stamp(now+600)
            }]});
            let mut pending = grace.clone();
            pending["collect"] =
                serde_json::json!({"outcome":"pending","tier":"pro","tx_hash":"0xrenewal"});
            // `present_subscription_quote` reads billing once before staging, so a neutral picture precedes each of the two `call()`s below (`first`, then `again`).
            let probe = serde_json::json!({"safe":safe,"layers":[]});
            let (port, requests) = curator_sequence(vec![
                probe.clone(),
                grace.clone(),
                pending.clone(),
                pending.clone(),
                probe,
                pending.clone(),
                pending,
            ])
            .await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, Some("dlk_record_key"));
            if persisted {
                crate::onboard::paid_progress::save(
                    &svc.settings().state_dir(),
                    &crate::onboard::paid_progress::Progress {
                        safe,
                        curator: "dialectic".into(),
                        endpoint: endpoint.clone(),
                        tier: "pro".into(),
                        confirmation_unix: 1,
                        started_unix: 1,
                        state: "active".into(),
                        tx_hash: Some("0xold".into()),
                        indexed_as_of: None,
                        entitled_until: Some(now + 600),
                        observed_unix: now,
                        renewal_period: None,
                        paid_at: None,
                    },
                )
                .unwrap();
            }
            let first = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            assert_eq!(
                first["curators"][0]["collection_requested"], true,
                "{first}"
            );
            assert_eq!(first["curators"][0]["payment_progress"]["state"], "pending");
            drop(svc);
            let resumed = offline_service(dir.path()).await;
            let again = call(&resumed, serde_json::json!({"tier":"pro"}))
                .await
                .unwrap();
            assert_eq!(again["curators"][0]["collection_requested"], false);
            assert_eq!(again["curators"][0]["payment_progress"]["state"], "pending");
            let requests = requests.await.unwrap();
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.ends_with(r#"{"tier":"pro"}"#))
                    .count(),
                1
            );
        }
    }

    /// Pro paid and settled, then lapsed, with an older build's record left "unknown": asking for Basic settles the record on the curator's own answer first, and Basic is quoted.
    #[tokio::test]
    async fn n_s9_a_new_plan_is_quoted_once_the_lapsed_plans_record_settles() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]});
        let cooldown =
            serde_json::json!({"safe":safe,"checked":false,"retry_after_s":3600,"layers":[]});
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let paid = now - 5 * 86_400;
        let lapsed = serde_json::json!({"safe":safe,"indexed_as_of":stamp(now - 60),
            "effective_tier":{"id":"free","rank":0},"layers":[{"tier":"pro","state":"lapsed",
            "entitled":false,"last_payment_at":stamp(paid),"next_payment_due":stamp(paid + 172_800),
            "paid_until":stamp(paid + 345_600)}]});
        let (port, server) = curator_sequence(vec![
            empty.clone(),
            empty,
            cooldown,
            lapsed.clone(),
            lapsed.clone(),
            lapsed.clone(),
            lapsed,
        ])
        .await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, Some("dlk_record_key"));
        // A Pro checkout (sets the Base payer and a confirmed Pro consent).
        call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        // The record as an older build left it.
        let state = svc.settings().state_dir();
        let mut stuck =
            crate::onboard::paid_progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
        stuck.state = "unknown".into();
        stuck.tx_hash = Some("0xpaid".into());
        stuck.paid_at = Some(paid);
        stuck.entitled_until = Some(now + 86_400);
        stuck.indexed_as_of = None;
        crate::onboard::paid_progress::save(&state, &stuck).unwrap();
        let quoted = svc
            .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                machine: Some("demo".into()),
                tier: Some("basic".into()),
            }))
            .await
            .expect("the lapsed plan's settled record no longer blocks a new plan");
        let quoted: serde_json::Value =
            serde_json::from_str(&quoted.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(quoted["quote"]["terms"]["tier_id"], "basic", "{quoted}");
        let settled =
            crate::onboard::paid_progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
        assert_eq!(settled.state, "expired");
        server.abort();
    }

    #[tokio::test]
    async fn unsent_cooldown_survives_passive_refresh_restart_and_fresh_consent() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]});
        let cooldown =
            // An hour, not ten seconds: the cooldown must survive a restart without racing the wall clock under load.
            serde_json::json!({"safe":safe,"checked":false,"retry_after_s":3600,"layers":[]});
        let (port, requests) = curator_sequence(vec![
            // `present_subscription_quote` reads billing once before staging, so one neutral picture precedes each of its calls below (call1, the standalone quote, call2).
            empty.clone(),
            empty.clone(),
            cooldown.clone(),
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty.clone(),
            empty,
            cooldown,
        ])
        .await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, Some("dlk_record_key"));
        let first = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        assert_eq!(
            first["curators"][0]["payment_progress"]["state"],
            "not_collected"
        );
        let quoted = svc
            .present_subscription_quote(Parameters(PresentSubscriptionQuoteArgs {
                machine: Some("demo".into()),
                tier: Some("pro".into()),
            }))
            .await
            .unwrap();
        let quoted: serde_json::Value =
            serde_json::from_str(&quoted.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(
            first["curators"][0]["endpoint"],
            quoted["quote"]["endpoint"]
        );
        assert_eq!(
            first["curators"][0]["request_url"],
            format!("{endpoint}/v1/billing/check_now")
        );
        let mut observations = Vec::new();
        for refresh in [false, true] {
            let result = svc
                .get_billing_status(Parameters(BillingStatusArgs {
                    machine: Some("demo".into()),
                    refresh_index: Some(refresh),
                }))
                .await
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
            assert_eq!(
                body["curators"][0]["payment_progress"]["state"], "not_collected",
                "{body}"
            );
            assert_eq!(body["curators"][0]["endpoint"], quoted["quote"]["endpoint"]);
            observations.push(body);
        }
        if let Some(path) = std::env::var_os("ORBIT_TEST_BILLING_WIRE_CAPTURE") {
            std::fs::write(path, serde_json::to_vec_pretty(&serde_json::json!({
                "provenance":"Unmodified JSON outputs from actual Service local HTTP cooldown lifecycle test; synthetic payer and signed catalog.",
                "quote":quoted,"collection":first,"status":observations,
            })).unwrap()).unwrap();
        }
        drop(svc);
        let resumed = offline_service(dir.path()).await;
        let persisted = crate::onboard::paid_progress::load(
            &resumed.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
        )
        .unwrap()
        .unwrap();
        assert_eq!(persisted.state, "not_collected");
        let again = call(&resumed, serde_json::json!({"tier":"pro"}))
            .await
            .unwrap();
        assert_eq!(
            again["curators"][0]["collection_requested"], true,
            "{again}"
        );
        assert_eq!(
            again["curators"][0]["payment_progress"]["state"],
            "not_collected"
        );
        assert_eq!(
            requests
                .await
                .unwrap()
                .iter()
                .filter(|r| r.ends_with(r#"{"tier":"pro"}"#))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn persisted_sending_cooldown_never_authorizes_another_collection() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let cooldown =
            // An hour, not ten seconds: the cooldown must survive a restart without racing the wall clock under load.
            serde_json::json!({"safe":safe,"checked":false,"retry_after_s":3600,"layers":[]});
        // `present_subscription_quote` reads billing once before staging, so a neutral picture precedes each of the three `call()`s below.
        let probe = serde_json::json!({"safe":safe,"layers":[]});
        let (port, requests) = curator_sequence(vec![
            probe.clone(),
            serde_json::json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}]}),
            probe.clone(),
            cooldown.clone(),
            probe,
            cooldown,
        ])
        .await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, Some("dlk_record_key"));
        call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        let mut progress = crate::onboard::paid_progress::load(
            &svc.settings().state_dir(),
            safe,
            "dialectic",
            &endpoint,
            "pro",
        )
        .unwrap()
        .unwrap();
        progress.state = "sending".into();
        progress.tx_hash = None;
        progress.entitled_until = None;
        crate::onboard::paid_progress::save(&svc.settings().state_dir(), &progress).unwrap();
        drop(svc);
        let resumed = offline_service(dir.path()).await;
        for _ in 0..2 {
            let result = call(&resumed, serde_json::json!({"tier":"pro"}))
                .await
                .unwrap();
            assert_eq!(result["curators"][0]["collection_requested"], false);
            assert_eq!(
                result["curators"][0]["payment_progress"]["state"],
                "unknown"
            );
        }
        assert!(
            requests
                .await
                .unwrap()
                .iter()
                .all(|r| r.starts_with("GET ") || r.ends_with("{}"))
        );
    }

    #[tokio::test]
    async fn current_payment_period_skips_collection() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let picture = serde_json::json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":true,
            "next_payment_due":"2098-01-01T00:00:00Z","paid_until":"2099-01-01T00:00:00Z"}]});
        // `present_subscription_quote` reads billing once before staging, so a neutral (also GET-shaped) picture precedes the real read below.
        let (port, requests) =
            curator_sequence(vec![serde_json::json!({"safe":safe,"layers":[]}), picture]).await;
        install_feed_package(
            &svc,
            &format!("http://127.0.0.1:{port}"),
            Some("dlk_record_key"),
        );
        let result = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        assert_eq!(result["curators"][0]["collection_requested"], false);
        assert!(
            requests
                .await
                .unwrap()
                .iter()
                .all(|r| r.starts_with("GET "))
        );
    }

    #[tokio::test]
    async fn a_200_surfaces_collect_outcome_and_posts_tier_pro() {
        // macOS's default /var temp path is a symlink. Approval storage
        // intentionally refuses symlink ancestors, so use the physical path.
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let picture = serde_json::json!({
            "safe":safe,
            "checked": true,
            "layers": [],
            "collect": {
                "outcome": "pulled",
                "tier": "pro",
                "amount": "20000",
                "tx_hash": "0xabc"
            }
        });
        let paid = serde_json::json!({"safe":safe,"checked":true,"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}],"balance":"0","allowance":"0"});
        // `present_subscription_quote` reads billing once before staging, so a neutral picture precedes each of the two `call()`s below.
        let probe = serde_json::json!({"safe":safe,"layers":[]});
        let (port, req) = curator_sequence(vec![
            probe.clone(),
            serde_json::json!({"safe":safe,"layers":[]}),
            picture,
            paid.clone(),
            probe,
            paid,
        ])
        .await;
        install_feed_package(
            &svc,
            &format!("http://127.0.0.1:{port}"),
            Some("dlk_record_key"),
        );
        let v = call(&svc, serde_json::json!({ "safe": "demo", "tier": "pro" }))
            .await
            .unwrap();
        assert_eq!(v["tier"], "pro");
        let c = &v["curators"][0];
        assert_eq!(c["read"], "reported");
        assert_eq!(c["collect"]["outcome"], "pulled");
        assert_eq!(c["endpoint"], format!("http://127.0.0.1:{port}"));
        let note = c["note"].as_str().unwrap();
        assert!(note.contains("paid packages"), "{note}");
        assert!(note.contains("no collection"), "{note}");
        assert_eq!(c["payment_progress"]["state"], "active");
        assert_eq!(
            crate::onboard::subscribe::picture(&svc.settings().state_dir())["step"],
            "active"
        );
        // Recreate the service from the same disk state, as after a restart.
        drop(svc);
        let resumed = offline_service(dir.path()).await;
        let again = call(&resumed, serde_json::json!({"safe":"demo","tier":"pro"}))
            .await
            .unwrap();
        assert_eq!(again["curators"][0]["collection_requested"], false);
        let requests = req.await.unwrap();
        // requests[0] and requests[4] are `present_subscription_quote`'s own billing read before each `call()` below stages a quote; the rest is check_now's own sequence (a read, the tier-bearing send, then empty-body reconciles).
        assert_eq!(requests.len(), 6, "{requests:?}");
        assert!(requests[0].starts_with("GET /v1/billing_status"));
        assert!(requests[1].starts_with("GET /v1/billing_status"));
        assert!(requests[2].starts_with("POST /v1/billing/check_now"));
        assert!(requests[2].contains(r#""tier":"pro""#));
        assert!(requests[4].starts_with("GET /v1/billing_status"));
        for i in [3usize, 5] {
            assert!(requests[i].starts_with("POST /v1/billing/check_now"));
            assert!(requests[i].ends_with("{}"));
            assert!(!requests[i].contains("tier"));
        }
        assert!(
            requests[2]
                .to_ascii_lowercase()
                .contains("authorization: bearer dlk_record_key")
        );
        assert!(!v.to_string().contains("dlk_record_key"), "{v}");
    }
    #[tokio::test]
    async fn delayed_index_after_restart_reconciles_without_another_collection() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let free = serde_json::json!({"safe":safe,"layers":[]});
        let paid = serde_json::json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}],"balance":"0","allowance":"0"});
        // `present_subscription_quote` reads billing once before staging, so a neutral picture precedes the `call()` below.
        let (port,requests)=curator_sequence(vec![free.clone(), free.clone(),
            serde_json::json!({"safe":safe,"collect":{"outcome":"pulled","tx_hash":"0xdelayed"},"layers":[]}),
            free,paid]).await;
        install_feed_package(
            &svc,
            &format!("http://127.0.0.1:{port}"),
            Some("dlk_local_fixture"),
        );
        let first = call(&svc, serde_json::json!({"safe":"demo","tier":"pro"}))
            .await
            .unwrap();
        assert_eq!(
            first["curators"][0]["payment_progress"]["state"],
            "awaiting_index"
        );
        drop(svc);
        let resumed = offline_service(dir.path()).await;
        resumed
            .inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .chain = "base".into();
        let r = resumed
            .get_billing_status(Parameters(BillingStatusArgs {
                machine: Some("demo".into()),
                refresh_index: None,
            }))
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(body["curators"][0]["payment_progress"]["state"], "active");
        let requests = requests.await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.contains(r#""tier":"pro""#))
                .count(),
            1
        );
        assert!(requests.last().unwrap().ends_with("{}"));
    }

    /// A curator that answers each billing request with a status.
    async fn curator_answers(
        answers: Vec<(u16, serde_json::Value)>,
    ) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        curator_responses(
            answers
                .into_iter()
                .map(|(status, picture)| {
                    (
                        status,
                        "Content-Type: application/json\r\n".to_string(),
                        picture.to_string(),
                    )
                })
                .collect(),
        )
        .await
    }

    /// The same stub with each billing answer's status, extra header lines and raw body given.
    async fn curator_responses(
        answers: Vec<(u16, String, String)>,
    ) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        curator_responses_rpc(
            answers,
            std::sync::Arc::new(std::sync::atomic::AtomicU64::new(6)),
        )
        .await
    }

    /// The same again, with the number an ERC-20 `allowance` read answers (every other chain read
    /// keeps its fixed answer).
    async fn curator_responses_rpc(
        answers: Vec<(u16, String, String)>,
        word: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, headers, picture) in answers {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut buf = Vec::new();
                    loop {
                        let mut chunk = [0; 4096];
                        let n = stream.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&buf[..end]);
                            let length = headers
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|n| n.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if buf.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    let raw = String::from_utf8(buf).unwrap();
                    let billing = raw.starts_with("GET /v1/billing_status")
                        || raw.starts_with("POST /v1/billing/check_now");
                    let json = "Content-Type: application/json\r\n".to_string();
                    let (code, head, body) = if raw.starts_with("GET /v1/catalog") {
                        (200, json, signed_pricing().to_string())
                    } else if billing {
                        requests.push(raw.clone());
                        (status, headers.clone(), picture.clone())
                    } else {
                        let rpc: serde_json::Value =
                            serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap()).unwrap();
                        (200, json, serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {let call=&rpc["params"][0];let allowance=[&call["data"],&call["input"]].iter().any(|d|d.as_str().is_some_and(|d|d.starts_with("0xdd62ed3e")));format!("0x{:064x}",if allowance {word.load(std::sync::atomic::Ordering::SeqCst)} else {6})}}).to_string())
                    };
                    stream.write_all(format!("HTTP/1.1 {code} X\r\n{head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                    if billing {
                        break;
                    }
                }
            }
            requests
        });
        (port, server)
    }

    /// The paying Safe's Dialectic key in the store, and billing configured.
    fn vat_setup(svc: &Service, endpoint: &str, billing: Option<&str>) {
        let safe = svc.machine_cfg("demo").unwrap().safe;
        svc.inner
            .credentials
            .store("dialectic", "dlk_record_key", endpoint, 1, Some(safe))
            .unwrap();
        svc.inner.settings.write().unwrap().packages.billing_url = billing.map(String::from);
    }

    fn vat_scope(svc: &Service) -> crate::vat_checkout::Scope {
        crate::vat_checkout::Scope {
            safe: svc.machine_cfg("demo").unwrap().safe,
            chain_id: 8453,
        }
    }

    fn vat_statement(safe: alloy::primitives::Address, tier: &str) -> serde_json::Value {
        serde_json::json!({"payload":{"v":1,"safe":format!("{safe:#x}"),"chain_id":8453,"tier":tier,
            "terms_version":1,"country":"DE","checkout_id":"c-1","issued_at":1_763_700_000u64},
            "sig":format!("0x{}","ab".repeat(65))})
    }

    #[tokio::test]
    async fn attestation_passed_to_check_now() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]});
        let pending = serde_json::json!({"safe":safe,"layers":[],"collect":{"outcome":"refused","tier":"pro"}});
        let (port, requests) =
            curator_answers(vec![(200, empty.clone()), (200, empty), (200, pending)]).await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, None);
        let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
        vat_setup(&svc, &endpoint, Some(&billing));
        // The statement is fetched from billing once (none kept yet), kept,
        // and carried in the collect body.
        *fake.attestation.lock().unwrap() = Some(vat_statement(safe, "pro"));
        let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        assert_eq!(r["curators"][0]["checkout_statement_sent"], true, "{r}");
        let reqs = requests.await.unwrap();
        let poke = reqs
            .iter()
            .find(|r| r.starts_with("POST /v1/billing/check_now"))
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(poke.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["tier"], "pro");
        assert_eq!(body["attestation"], vat_statement(safe, "pro"));
        assert!(
            crate::vat_checkout::attestation_for(
                &svc.settings().state_dir(),
                vat_scope(&svc),
                "pro"
            )
            .is_some()
        );
        // Billing only ever got Dialectic's key for this Safe.
        assert!(
            fake.seen
                .lock()
                .unwrap()
                .iter()
                .all(|s| s.1 == "Bearer dlk_record_key")
        );
    }

    #[tokio::test]
    async fn check_now_retry_after_honoured() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]});
        let cooldown =
            serde_json::json!({"safe":safe,"checked":false,"retry_after_s":20,"layers":[]});
        let (port, _requests) =
            curator_answers(vec![(200, empty.clone()), (200, empty), (200, cooldown)]).await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, None);
        vat_setup(&svc, &endpoint, None);
        assert!(crate::vat_checkout::store_attestation(
            &svc.settings().state_dir(),
            vat_scope(&svc),
            "pro",
            &vat_statement(safe, "pro")
        ));
        let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        let c = &r["curators"][0];
        assert_eq!(c["retry_after_s"], 20, "{r}");
        let note = c["note"].as_str().unwrap();
        assert!(
            note.contains("Wait 20 seconds") && note.contains("isn't an error"),
            "{note}"
        );
        assert_eq!(c["payment_progress"]["state"], "not_collected");
    }

    #[tokio::test]
    async fn market_closed_plain_words_free_kept() {
        for (slug, words) in [
            ("market_closed", crate::vat_checkout::MARKET_CLOSED),
            ("checkout_needed", "Please confirm your details first."),
        ] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]});
            let refusal = if slug == "market_closed" {
                serde_json::json!({"error":slug})
            } else {
                serde_json::json!({"error":slug,"owner_words":words})
            };
            let (port, _r) =
                curator_answers(vec![(200, empty.clone()), (200, empty), (403, refusal)]).await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, None);
            // A checkout is only asked for where billing is configured (see checkout_needed_without_billing_never_loops).
            vat_setup(
                &svc,
                &endpoint,
                (slug == "checkout_needed").then_some("http://127.0.0.1:9"),
            );
            crate::vat_checkout::store_attestation(
                &svc.settings().state_dir(),
                vat_scope(&svc),
                "pro",
                &vat_statement(safe, "pro"),
            );
            let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            let c = &r["curators"][0];
            assert_eq!(c["read"], slug, "{r}");
            assert_eq!(c["owner_words"], words);
            assert_eq!(c["free_kept"], true);
            assert_eq!(
                c["payment_progress"]["state"], "not_collected",
                "nothing pulled, nothing left unresolved"
            );
            let kept = crate::vat_checkout::attestation_for(
                &svc.settings().state_dir(),
                vat_scope(&svc),
                "pro",
            );
            assert_eq!(
                kept.is_none(),
                slug == "checkout_needed",
                "a refused statement is dropped"
            );
            for w in ["403", "HTTP", "slug", "error"] {
                assert!(!c["owner_words"].as_str().unwrap().contains(w));
            }
        }
    }

    /// The curator asks for a checkout while this Orbit has no billing service: start_checkout would answer not_needed, so asking would loop; say plainly that paid plans can't be bought here, and never send the agent back to a checkout.
    #[tokio::test]
    async fn checkout_needed_without_billing_never_loops() {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]});
        let refusal = serde_json::json!({"error":"checkout_needed",
            "owner_words":"Before this payment, please confirm your details for the plan."});
        let (port, _r) =
            curator_answers(vec![(200, empty.clone()), (200, empty), (403, refusal)]).await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, None);
        vat_setup(&svc, &endpoint, None);
        let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        let c = &r["curators"][0];
        assert_eq!(c["read"], "paid_unavailable", "{r}");
        assert_eq!(c["owner_words"], crate::vat_checkout::PAID_UNAVAILABLE);
        assert_eq!(
            crate::vat_checkout::PAID_UNAVAILABLE,
            "Paid plans can't be bought from this Orbit right now. Your current plan and Free keep working."
        );
        assert_eq!(c["free_kept"], true);
        assert_eq!(c["checked"], false);
        let note = c["note"].as_str().unwrap();
        assert!(
            !note.contains("Run start_checkout") && note.contains("Don't start a checkout"),
            "{note}"
        );
        assert!(!r.to_string().contains("confirm your details"), "{r}");
    }

    /// The confirmed payment reference the last `call` used, and the review it came from.
    fn confirmed(
        svc: &Service,
    ) -> (
        crate::onboard::subscription_consent::Review,
        crate::onboard::subscription_consent::Reference,
    ) {
        use crate::onboard::subscription_consent as consent;
        let cfg = svc.machine_cfg("demo").unwrap();
        let payer = consent::Payer {
            safe: "demo".into(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: cfg.safe,
            module_address: cfg.module,
        };
        let review = consent::load(&svc.settings().state_dir(), &payer)
            .unwrap()
            .unwrap();
        let reference = review.quote.reference();
        (review, reference)
    }

    /// `check_now` again for the payment already confirmed: no new quote and no new approval.
    async fn check_again(svc: &Service) -> serde_json::Value {
        let (_, reference) = confirmed(svc);
        let args: CheckNowArgs = serde_json::from_value(serde_json::json!({
            "tier": "pro",
            "payment": serde_json::to_value(&reference).unwrap(),
        }))
        .unwrap();
        let r = svc.check_now(Parameters(args)).await.unwrap();
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    const JSON_HEAD: &str = "Content-Type: application/json\r\n";

    fn all_text(v: &serde_json::Value) -> String {
        v.to_string()
    }

    /// One purchase whose collection request meets `throttle`, then `later` billing answers.
    async fn throttled_purchase(
        dir: &std::path::Path,
        throttle: (u16, String, String),
        later: Vec<(u16, String, String)>,
        word: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> (
        Service,
        String,
        serde_json::Value,
        tokio::task::JoinHandle<Vec<String>>,
    ) {
        let svc = offline_service(dir).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]}).to_string();
        let mut answers = vec![
            (200, JSON_HEAD.to_string(), empty.clone()),
            (200, JSON_HEAD.to_string(), empty),
            throttle,
        ];
        answers.extend(later);
        let (port, requests) = curator_responses_rpc(answers, word).await;
        let endpoint = format!("http://127.0.0.1:{port}");
        install_feed_package(&svc, &endpoint, None);
        vat_setup(&svc, &endpoint, None);
        let first = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
        (svc, endpoint, first, requests)
    }

    fn plain_429() -> (u16, String, String) {
        (
            429,
            JSON_HEAD.to_string(),
            r#"{"error":"rate_limited"}"#.to_string(),
        )
    }

    fn six() -> std::sync::Arc<std::sync::atomic::AtomicU64> {
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(6))
    }

    /// A rate limit (429) or an edge throttle (503 with a page, not JSON) on the collection
    /// request is told by its status code and is not evidence that nothing was pulled: the send
    /// stays counted, the attempt stays this period's unconfirmed one, a new approval for the
    /// period stays refused, and the words are plain with a `next` that says when to ask again.
    #[tokio::test]
    async fn a_throttled_collection_stays_unconfirmed_with_its_send_counted() {
        use crate::onboard::paid_progress as progress;
        for (status, headers, body, wait) in [
            (
                429u16,
                format!("{JSON_HEAD}Retry-After: 7\r\n"),
                r#"{"error":"rate_limited","retry_after_s":30}"#.to_string(),
                Some(7),
            ),
            (
                429,
                JSON_HEAD.to_string(),
                r#"{"error": "cooldown", "retry_after": 10}"#.to_string(),
                Some(10),
            ),
            (
                429,
                "Content-Type: text/plain\r\n".to_string(),
                "slow down".to_string(),
                None,
            ),
            (
                503,
                "Content-Type: text/html\r\n".to_string(),
                "<html><body>Service Unavailable</body></html>".to_string(),
                None,
            ),
        ] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let (svc, endpoint, r, _requests) =
                throttled_purchase(dir.path(), (status, headers, body), vec![], six()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let state = svc.settings().state_dir();
            let c = &r["curators"][0];
            assert_eq!(c["read"], "rate_limited", "{status}: {r}");
            assert_eq!(c["checked"], false);
            assert_eq!(c["collection_requested"], true, "{r}");
            assert_eq!(
                c["owner_words"],
                super::super::read_tools::UNCONFIRMED_WORDS
            );
            assert_eq!(
                super::super::read_tools::UNCONFIRMED_WORDS,
                "Your plan payment hasn't been confirmed yet. Orbit will check again shortly; there's nothing you need to do."
            );
            match wait {
                Some(s) => assert_eq!(c["retry_after_s"], s, "{r}"),
                None => assert!(c.get("retry_after_s").is_none(), "{r}"),
            }
            let next = r["next"].as_str().unwrap();
            assert_eq!(
                c["payment_progress"]["next"], next,
                "one instruction, not two"
            );
            assert!(!all_text(c).contains("after a day"), "{c}");
            assert!(next.contains("next routine"), "{next}");
            assert!(next.contains("no new approval"), "{next}");
            assert!(next.contains("isn't a failed payment"), "{next}");
            let words = c["owner_words"].as_str().unwrap();
            for raw in ["429", "503", "HTTP", "cooldown", "<html", "{"] {
                assert!(!next.contains(raw), "{raw}: {next}");
                assert!(!words.contains(raw), "{raw}: {words}");
            }
            let all = r.to_string();
            assert!(
                !all.contains("Service Unavailable") && !all.contains("slow down"),
                "{all}"
            );
            // Orbit's own records: the send is counted and the attempt is open.
            let p = progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
            assert!(progress::unresolved(&p), "{status}: {}", p.state);
            assert!(progress::open_retry(&state, &p, chrono::Utc::now().timestamp()).is_some());
            assert_eq!(
                progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                    .unwrap()
                    .unwrap()
                    .sends,
                1
            );
            // The gate a second approval for the same period meets is the one it met before.
            assert!(progress::blocks(&p, p.confirmation_unix + 60));
        }
    }

    fn html_503() -> (u16, String, String) {
        (
            503,
            "Content-Type: text/html\r\n".to_string(),
            "<html><body>Service Unavailable</body></html>".to_string(),
        )
    }

    fn cooldown_200(safe: alloy::primitives::Address) -> (u16, String, String) {
        (
            200,
            JSON_HEAD.to_string(),
            // No wait left by the time the next call runs.
            serde_json::json!({"safe":safe,"checked":false,"retry_after_s":1,"layers":[]})
                .to_string(),
        )
    }

    /// After a rate limit, an edge throttle or the curator's cooldown, the next call asks the
    /// curator about the same period again: no new approval, no new send record, and its
    /// normal answer is this attempt's collection.
    #[tokio::test]
    async fn the_next_call_completes_the_same_attempt_with_one_send_record() {
        use crate::onboard::paid_progress as progress;
        for shape in ["429", "503", "cooldown"] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let safe = offline_service(dir.path())
                .await
                .machine_cfg("demo")
                .unwrap()
                .safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]}).to_string();
            let pulled = serde_json::json!({"safe":safe,"checked":true,"layers":[],
                "collect":{"outcome":"pulled","tx_hash":format!("0x{}", "ab".repeat(32))}})
            .to_string();
            let first_answer = match shape {
                "429" => plain_429(),
                "503" => html_503(),
                _ => cooldown_200(safe),
            };
            let (svc, endpoint, first, requests) = throttled_purchase(
                dir.path(),
                first_answer,
                vec![
                    (200, JSON_HEAD.to_string(), empty),
                    (200, JSON_HEAD.to_string(), pulled),
                ],
                six(),
            )
            .await;
            assert!(
                first["curators"][0]["collect"].is_null(),
                "{shape}: {first}"
            );
            let state = svc.settings().state_dir();
            let before = progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
            assert!(
                progress::open_retry(&state, &before, chrono::Utc::now().timestamp()).is_some(),
                "{shape}"
            );
            let again = check_again(&svc).await;
            let c = &again["curators"][0];
            assert_eq!(c["collection_requested"], true, "{shape}: {again}");
            assert_eq!(c["collect"]["outcome"], "pulled", "{shape}: {again}");
            let p = progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
            assert_eq!(
                p.started_unix, before.started_unix,
                "{shape}: the same attempt"
            );
            assert!(p.tx_hash.is_some(), "{shape}");
            assert!(
                progress::open_retry(&state, &p, chrono::Utc::now().timestamp()).is_none(),
                "{shape}"
            );
            assert_eq!(
                progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                    .unwrap()
                    .unwrap()
                    .sends,
                1,
                "{shape}: asking again is not a second send"
            );
            assert_eq!(
                requests
                    .await
                    .unwrap()
                    .iter()
                    .filter(|r| r.starts_with("POST /v1/billing/check_now")
                        && r.contains(r#""tier":"pro""#))
                    .count(),
                2,
                "{shape}"
            );
        }
    }

    /// The curator's own record showing the period paid settles the attempt as paid, and
    /// nothing is asked to be collected again.
    #[tokio::test]
    async fn a_paid_status_closes_the_unconfirmed_attempt_as_paid() {
        use crate::onboard::paid_progress as progress;
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let paid = serde_json::json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}]})
            .to_string();
        let (svc, endpoint, _first, requests) = throttled_purchase(
            dir.path(),
            plain_429(),
            vec![(200, JSON_HEAD.to_string(), paid)],
            six(),
        )
        .await;
        let state = svc.settings().state_dir();
        let again = check_again(&svc).await;
        let c = &again["curators"][0];
        assert_eq!(c["collection_requested"], false, "{again}");
        assert_eq!(c["payment_progress"]["state"], "active", "{again}");
        let p = progress::load(&state, safe, "dialectic", &endpoint, "pro")
            .unwrap()
            .unwrap();
        assert_eq!(p.state, "active");
        assert!(progress::open_retry(&state, &p, chrono::Utc::now().timestamp()).is_none());
        assert_eq!(
            requests
                .await
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("POST /v1/billing/check_now"))
                .count(),
            1,
            "a paid period is not asked for again"
        );
    }

    /// Rate limits again and again never close the attempt, never count a second send and
    /// never free a second approval, whatever a chain read would show; a wait the curator
    /// asked for is kept without asking it again early.
    #[tokio::test]
    async fn repeated_rate_limits_never_close_the_attempt() {
        use crate::onboard::paid_progress as progress;
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let safe = offline_service(dir.path())
            .await
            .machine_cfg("demo")
            .unwrap()
            .safe;
        let empty = serde_json::json!({"safe":safe,"layers":[]}).to_string();
        let pulled = serde_json::json!({"safe":safe,"checked":true,"layers":[],
            "collect":{"outcome":"pulled","tx_hash":format!("0x{}", "ab".repeat(32))}})
        .to_string();
        let word = six();
        let (svc, endpoint, _first, _requests) = throttled_purchase(
            dir.path(),
            plain_429(),
            vec![
                (200, JSON_HEAD.to_string(), empty.clone()),
                html_503(),
                (200, JSON_HEAD.to_string(), empty),
                (
                    429,
                    format!("{JSON_HEAD}Retry-After: 600\r\n"),
                    r#"{"error":"rate_limited","retry_after_s":600}"#.to_string(),
                ),
                // Never asked for: a call inside the wait must not reach the curator, and this
                // keeps the stub answering the other reads.
                (200, JSON_HEAD.to_string(), pulled),
            ],
            word.clone(),
        )
        .await;
        let state = svc.settings().state_dir();
        let load = || {
            progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap()
        };
        let started = load().started_unix;
        // A reference connection that shows the approval exactly as given changes nothing.
        let (review, _) = confirmed(&svc);
        word.store(
            review.quote.terms.amount_raw.parse().unwrap(),
            std::sync::atomic::Ordering::SeqCst,
        );
        crate::onboard::reference_rpc::set_test_references(vec![endpoint.clone()]);
        for round in 0..2 {
            let r = check_again(&svc).await;
            let c = &r["curators"][0];
            assert_eq!(c["read"], "rate_limited", "{round}: {r}");
            assert_eq!(
                c["owner_words"],
                super::super::read_tools::UNCONFIRMED_WORDS
            );
            let p = load();
            assert!(progress::unresolved(&p), "{round}: {}", p.state);
            assert_eq!(p.started_unix, started);
            assert!(progress::blocks(&p, p.confirmation_unix + 60));
        }
        // The curator asked for ten minutes: a call before then is answered without asking it.
        let early = check_again(&svc).await;
        crate::onboard::reference_rpc::set_test_references(vec![]);
        let c = &early["curators"][0];
        assert_eq!(c["read"], "rate_limited", "{early}");
        assert!(
            c["retry_after_s"]
                .as_u64()
                .is_some_and(|s| s > 0 && s <= 600),
            "{early}"
        );
        assert!(progress::unresolved(&load()));
        assert_eq!(
            progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap()
                .sends,
            1
        );
        assert!(
            early["curators"][0]["collect"].is_null(),
            "not asked: {early}"
        );
        assert!(
            load().tx_hash.is_none(),
            "the curator was not asked inside the wait"
        );
    }

    /// A rate limit on the reads that come before any collection request is a plain wait:
    /// nothing was asked to be collected, so nothing is recorded and nothing is unconfirmed.
    #[tokio::test]
    async fn a_throttled_read_before_any_send_is_a_plain_wait() {
        use crate::onboard::paid_progress as progress;
        for (status, headers, body) in [
            (
                429u16,
                format!("{JSON_HEAD}Retry-After: 5\r\n"),
                r#"{"error":"rate_limited","retry_after_s":5}"#.to_string(),
            ),
            (
                503,
                "Content-Type: text/html\r\n".to_string(),
                "<html>busy</html>".to_string(),
            ),
        ] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]}).to_string();
            let (port, requests) = curator_responses(vec![
                (200, JSON_HEAD.to_string(), empty),
                (status, headers, body),
            ])
            .await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, None);
            vat_setup(&svc, &endpoint, None);
            let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            let c = &r["curators"][0];
            assert_eq!(c["read"], "rate_limited", "{status}: {r}");
            assert_eq!(c["collection_requested"], false, "{r}");
            assert_eq!(c["owner_words"], crate::feed::billing::THROTTLED_WORDS);
            assert!(r["next"].as_str().unwrap().contains("next routine"), "{r}");
            let state = svc.settings().state_dir();
            assert!(
                progress::load(&state, safe, "dialectic", &endpoint, "pro")
                    .unwrap()
                    .is_none_or(|p| !progress::unresolved(&p))
            );
            assert!(
                progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                    .unwrap()
                    .is_none()
            );
            assert!(
                requests
                    .await
                    .unwrap()
                    .iter()
                    .all(|r| !r.starts_with("POST /v1/billing/check_now"))
            );
        }
    }

    /// The curator's cooldown answer (200 with `retry_after_s`, no pull) gets the wait `next`
    /// with or without a checkout statement, and the send it answered stays counted.
    #[tokio::test]
    async fn a_cooldown_answer_says_to_wait_and_keeps_its_send_counted() {
        use crate::onboard::paid_progress as progress;
        for with_statement in [false, true] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]});
            let cooldown =
                serde_json::json!({"safe":safe,"checked":false,"retry_after_s":20,"layers":[]});
            let (port, _r) =
                curator_answers(vec![(200, empty.clone()), (200, empty), (200, cooldown)]).await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, None);
            vat_setup(&svc, &endpoint, None);
            let state = svc.settings().state_dir();
            if with_statement {
                assert!(crate::vat_checkout::store_attestation(
                    &state,
                    vat_scope(&svc),
                    "pro",
                    &vat_statement(safe, "pro")
                ));
            }
            let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            let c = &r["curators"][0];
            assert_eq!(c["read"], "reported", "{r}");
            assert_eq!(c["retry_after_s"], 20, "{r}");
            let note = c["note"].as_str().unwrap();
            assert!(note.contains("Nothing was collected"), "{note}");
            assert!(note.contains("isn't an error"), "{note}");
            assert_eq!(
                progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                    .unwrap()
                    .unwrap()
                    .sends,
                1
            );
        }
    }

    /// A gateway error after the request may have reached the curator (502, 504) or a dropped
    /// connection stays what it was: unanswered, the attempt kept open, the send counted.
    #[tokio::test]
    async fn a_collection_that_may_have_been_sent_stays_unconfirmed() {
        use crate::onboard::paid_progress as progress;
        let json = "Content-Type: application/json\r\n";
        for status in [502u16, 504] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]}).to_string();
            let (port, _r) = curator_responses(vec![
                (200, json.to_string(), empty.clone()),
                (200, json.to_string(), empty),
                (
                    status,
                    "Content-Type: text/html\r\n".to_string(),
                    "<html>bad gateway</html>".to_string(),
                ),
            ])
            .await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, None);
            vat_setup(&svc, &endpoint, None);
            let state = svc.settings().state_dir();
            let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            let c = &r["curators"][0];
            assert_eq!(c["read"], "unanswered", "{status}: {r}");
            assert_eq!(c["collection_requested"], true);
            let p = progress::load(&state, safe, "dialectic", &endpoint, "pro")
                .unwrap()
                .unwrap();
            assert!(progress::unresolved(&p), "{status}: {}", p.state);
            assert_eq!(
                progress::load_sends(&state, safe, "dialectic", &endpoint, "pro")
                    .unwrap()
                    .unwrap()
                    .sends,
                1
            );
        }
    }

    /// What the owner page reads after that refusal: the code stands for the confirmed
    /// payment that was refused, and a new confirmation is a new attempt with no refusal on it.
    #[tokio::test]
    async fn a_refused_purchase_stands_for_the_owner_page_until_the_next_attempt() {
        use crate::onboard::subscription_consent as consent;
        for off in [true, false] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]});
            let refusal = serde_json::json!({"error":"checkout_needed",
                "owner_words":"Before this payment, please confirm your details for the plan."});
            let (port, _r) =
                curator_answers(vec![(200, empty.clone()), (200, empty), (403, refusal)]).await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, None);
            let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
            vat_setup(&svc, &endpoint, Some(&billing));
            fake.checkout_off
                .store(off, std::sync::atomic::Ordering::SeqCst);
            call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            let state = svc.settings().state_dir();
            let cfg = svc.machine_cfg("demo").unwrap();
            let payer = consent::Payer {
                safe: "demo".into(),
                chain: "base".into(),
                chain_id: 8453,
                safe_address: cfg.safe,
                module_address: cfg.module,
            };
            let review = consent::load(&state, &payer).unwrap().unwrap();
            let reference = review.quote.reference();
            assert_eq!(
                consent::standing_refusal(&state, &reference, "pro").as_deref(),
                off.then_some("paid_unavailable"),
                "{off}"
            );
            assert_eq!(consent::standing_refusal(&state, &reference, "basic"), None);
            // The person asks for the plan again: the earlier refusal no longer describes it.
            let _guard = consent::lock(&state).ok().unwrap();
            consent::confirm_locked(
                &state,
                &reference,
                &review.quote,
                chrono::Utc::now().timestamp(),
            )
            .unwrap();
            assert_eq!(consent::standing_refusal(&state, &reference, "pro"), None);
        }
    }

    /// The curator asks for a checkout while billing answers that it runs none: the same plain
    /// sentence as with no billing service, and never a loop back to start_checkout. Once billing
    /// offers a checkout again, the agent is sent to it.
    #[tokio::test]
    async fn checkout_needed_while_billing_runs_no_checkout_never_loops() {
        for off in [true, false] {
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = offline_service(dir.path()).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let empty = serde_json::json!({"safe":safe,"layers":[]});
            let refusal = serde_json::json!({"error":"checkout_needed",
                "owner_words":"Before this payment, please confirm your details for the plan."});
            let (port, _r) =
                curator_answers(vec![(200, empty.clone()), (200, empty), (403, refusal)]).await;
            let endpoint = format!("http://127.0.0.1:{port}");
            install_feed_package(&svc, &endpoint, None);
            let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
            vat_setup(&svc, &endpoint, Some(&billing));
            fake.checkout_off
                .store(off, std::sync::atomic::Ordering::SeqCst);
            let r = call(&svc, serde_json::json!({"tier":"pro"})).await.unwrap();
            let c = &r["curators"][0];
            let note = c["note"].as_str().unwrap();
            assert_eq!(c["free_kept"], true);
            assert_eq!(c["checked"], false);
            if off {
                assert_eq!(c["read"], "paid_unavailable", "{r}");
                assert_eq!(c["owner_words"], crate::vat_checkout::PAID_UNAVAILABLE);
                assert!(
                    !note.contains("Run start_checkout") && note.contains("Don't start a checkout"),
                    "{note}"
                );
                assert!(!r.to_string().contains("confirm your details"), "{r}");
            } else {
                assert_eq!(c["read"], "checkout_needed", "{r}");
                assert!(note.contains("Run start_checkout"), "{note}");
            }
            assert!(
                crate::vat_checkout::checkout(&svc.settings().state_dir(), vat_scope(&svc))
                    .is_none(),
                "the question to billing keeps nothing"
            );
        }
    }

    /// `start_checkout` against a billing service that runs no checkout answers exactly what an
    /// Orbit with no billing service answers, and starts a real checkout as soon as billing
    /// offers one, with no restart.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn start_checkout_follows_billings_no_checkout_answer() {
        use crate::tools::vat_checkout_tools::StartCheckoutArgs;
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        svc.inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .chain = "base".into();
        let json = |r: rmcp::model::CallToolResult| -> serde_json::Value {
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        };
        let start = || async {
            json(
                svc.start_checkout(Parameters(StartCheckoutArgs {
                    machine: Some("demo".into()),
                    tier: "basic".into(),
                    country: None,
                }))
                .await
                .unwrap(),
            )
        };
        vat_setup(&svc, "https://feed.example", None);
        let unset = start().await;
        assert_eq!(unset["state"], "not_needed", "{unset}");
        let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
        vat_setup(&svc, "https://feed.example", Some(&billing));
        fake.checkout_off
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let off = start().await;
        assert_eq!(off, unset);
        assert!(
            crate::vat_checkout::checkout(&svc.settings().state_dir(), vat_scope(&svc)).is_none()
        );
        fake.checkout_off
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let on = start().await;
        assert_eq!(on["state"], "started", "{on}");
        assert!(on["question_id"].is_string(), "{on}");
    }

    /// With no billing service, receipts and invoices answer one plain sentence, with or without a key, never "try again shortly" or "Plans can't be bought".
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn receipts_without_billing_say_not_available_yet() {
        use crate::tools::vat_checkout_tools::{GetReceiptArgs, RequestInvoiceArgs};
        let tx = format!("0x{}", "ab".repeat(32));
        for keyed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let svc = offline_service(dir.path()).await;
            svc.inner
                .settings
                .write()
                .unwrap()
                .machines
                .get_mut("demo")
                .unwrap()
                .chain = "base".into();
            if keyed {
                vat_setup(&svc, "https://feed.example", None);
            }
            let read = |r: CallToolResult| -> serde_json::Value {
                serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
            };
            let receipt = read(
                svc.get_receipt(Parameters(GetReceiptArgs {
                    machine: Some("demo".into()),
                    tx_hash: tx.clone(),
                }))
                .await
                .unwrap(),
            );
            let invoice = read(
                svc.request_invoice(Parameters(RequestInvoiceArgs {
                    machine: Some("demo".into()),
                    tx_hash: tx.clone(),
                    name: "A Person".into(),
                    postal_address: "1 Street".into(),
                }))
                .await
                .unwrap(),
            );
            for v in [&receipt, &invoice] {
                assert_eq!(v["state"], "not_available", "keyed {keyed}: {v}");
                assert_eq!(v["owner_words"], "Receipts aren't available yet.");
            }
        }
    }

    /// A paid checkout needs the Terms first, on an existing install too, and whether or not billing is set up; billing isn't contacted until the person's own "I accept".
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn checkout_requires_terms_first() {
        use crate::tools::vat_checkout_tools::StartCheckoutArgs;
        let start = |svc: &Service| {
            let svc = svc.clone();
            async move {
                let r = svc
                    .start_checkout(Parameters(StartCheckoutArgs {
                        machine: Some("demo".into()),
                        tier: "basic".into(),
                        country: None,
                    }))
                    .await
                    .unwrap();
                serde_json::from_str::<serde_json::Value>(&r.content[0].as_text().unwrap().text)
                    .unwrap()
            }
        };
        // No billing service: Terms first, then the plain not_needed.
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut s = svc.inner.settings.write().unwrap();
            s.machines.get_mut("demo").unwrap().chain = "base".into();
            s.packages.terms_gate = true;
        }
        let r = start(&svc).await;
        assert_eq!(r["state"], "terms_needed", "{r}");
        assert_eq!(r["needed"], true);
        let words = r["owner_words"].as_str().unwrap();
        assert!(words.contains(crate::terms::TEXT), "{words}");
        assert!(words.contains(crate::terms::CHAT_ASK), "{words}");
        assert_eq!(r["terms"]["button"], crate::terms::PAGE_BUTTON);
        assert_eq!(r["next_action"]["tool"], "record_terms_reply");
        // An agent's own words never accept.
        let no = svc
            .record_terms_reply(Parameters(
                serde_json::from_value(serde_json::json!({"user_reply": "ok"})).unwrap(),
            ))
            .await
            .unwrap();
        assert!(
            no.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("terms_reply_needed")
        );
        assert_eq!(start(&svc).await["state"], "terms_needed");
        svc.record_terms_reply(Parameters(
            serde_json::from_value(serde_json::json!({"user_reply": "I accept"})).unwrap(),
        ))
        .await
        .unwrap();
        assert_eq!(start(&svc).await["state"], "not_needed");
        // Billing configured: nothing reaches it before the acceptance.
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut s = svc.inner.settings.write().unwrap();
            s.machines.get_mut("demo").unwrap().chain = "base".into();
            s.packages.terms_gate = true;
        }
        let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        svc.inner
            .credentials
            .store("dialectic", "dlk_d", "https://feed.example", 1, Some(safe))
            .unwrap();
        svc.inner.settings.write().unwrap().packages.billing_url = Some(billing);
        assert_eq!(start(&svc).await["state"], "terms_needed");
        assert!(fake.seen.lock().unwrap().is_empty(), "billing contacted");
        // The page's accept path works the same at any time.
        assert!(
            crate::owner::access_code_route::accept_page_terms(
                &svc.settings().state_dir(),
                crate::terms::VERSION,
                &crate::terms::text_hash()
            )
            .is_none()
        );
        assert_eq!(start(&svc).await["needed"], true);
        assert!(!fake.seen.lock().unwrap().is_empty());
    }

    // start_checkout is a write-build tool (the read-only build serves only
    // get_receipt of the checkout tools).
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn billing_never_receives_other_curator_key() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let safe = svc.machine_cfg("demo").unwrap().safe;
        {
            let mut s = svc.inner.settings.write().unwrap();
            s.machines.get_mut("demo").unwrap().chain = "base".into();
        }
        let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
        svc.inner.settings.write().unwrap().packages.billing_url = Some(billing.clone());
        // Another curator's key for this Safe, and a package's leftover key:
        // neither may go to billing.
        svc.inner
            .credentials
            .store(
                "acme",
                "dlk_acme_secret",
                "https://acme.example",
                1,
                Some(safe),
            )
            .unwrap();
        install_feed_package(&svc, "http://127.0.0.1:9", Some("dlk_package_leftover"));
        let r = svc
            .start_checkout(Parameters(
                crate::tools::vat_checkout_tools::StartCheckoutArgs {
                    machine: Some("demo".into()),
                    tier: "basic".into(),
                    country: None,
                },
            ))
            .await
            .unwrap();
        let r: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(r["state"], "no_key", "{r}");
        assert_eq!(r["owner_words"], crate::vat_checkout::NO_KEY);
        assert!(
            r["owner_words"]
                .as_str()
                .unwrap()
                .contains("Finish setup first")
        );
        assert!(
            fake.seen.lock().unwrap().is_empty(),
            "billing was contacted with some key"
        );
        // With Dialectic's key for this Safe, that key alone goes, to the
        // configured billing address.
        svc.inner
            .credentials
            .store(
                "dialectic",
                "dlk_dialectic_safe",
                "https://feed.example",
                1,
                Some(safe),
            )
            .unwrap();
        let r = svc
            .start_checkout(Parameters(
                crate::tools::vat_checkout_tools::StartCheckoutArgs {
                    machine: Some("demo".into()),
                    tier: "basic".into(),
                    country: None,
                },
            ))
            .await
            .unwrap();
        let r: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(r["needed"], true, "{r}");
        let seen = fake.seen.lock().unwrap();
        assert!(!seen.is_empty());
        assert!(
            seen.iter().all(|s| s.1 == "Bearer dlk_dialectic_safe"),
            "{:?}",
            seen.iter().map(|s| &s.1).collect::<Vec<_>>()
        );
    }

    /// Billing turned off with an empty address is the flow without a billing service, even on
    /// Dialectic's catalog and before the wallet has a key: no checkout is needed.
    // The built-in billing address is a normal build's; a test build has none (settings pins it).
    #[cfg(all(feature = "write", not(feature = "acceptance-fixtures")))]
    #[tokio::test]
    async fn an_empty_billing_address_means_no_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        {
            let mut s = svc.inner.settings.write().unwrap();
            s.machines.get_mut("demo").unwrap().chain = "base".into();
            s.packages.catalog_url = Some(crate::packages::catalog::default_catalog_url());
            assert_eq!(
                s.packages.billing_url(),
                Some(crate::settings::DEFAULT_BILLING_URL)
            );
            s.packages.billing_url = Some(String::new());
            assert_eq!(s.packages.billing_url(), None);
        }
        let r = svc
            .start_checkout(Parameters(
                crate::tools::vat_checkout_tools::StartCheckoutArgs {
                    machine: Some("demo".into()),
                    tier: "basic".into(),
                    country: None,
                },
            ))
            .await
            .unwrap();
        let r: serde_json::Value =
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(r["state"], "not_needed", "{r}");
        assert_eq!(r["needed"], false, "{r}");
    }

    /// `checkout_link` hands the person a link they can open: the billing service's own address
    /// survives the scrub every tool answer goes through, and nothing else in the answer does.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn checkout_link_reaches_the_person_whole() {
        use crate::tools::vat_checkout_tools::{
            CheckoutLinkArgs, StartCheckoutArgs, SubmitCheckoutArgs,
        };
        const PUBLIC: &str = "https://billing.orbit-link-tool.example";
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        svc.inner
            .settings
            .write()
            .unwrap()
            .machines
            .get_mut("demo")
            .unwrap()
            .chain = "base".into();
        let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
        vat_setup(&svc, "https://feed.example", Some(&billing));
        *fake.link_base.lock().unwrap() = Some(PUBLIC.into());
        // What loading a config with this billing address registers.
        let mut configured = svc.settings();
        configured.packages.billing_url = Some(PUBLIC.into());
        crate::redact::register_settings(&configured);
        let json = |r: rmcp::model::CallToolResult| -> serde_json::Value {
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        };
        let started = json(
            svc.start_checkout(Parameters(StartCheckoutArgs {
                machine: Some("demo".into()),
                tier: "basic".into(),
                country: None,
            }))
            .await
            .unwrap(),
        );
        assert_eq!(started["state"], "started", "{started}");
        fake.submits.lock().unwrap().push_back(serde_json::json!({
            "status": "needs_address",
            "owner_words": crate::vat_checkout::tests::NEEDS_ADDRESS,
        }));
        let submitted = json(
            svc.submit_checkout(Parameters(SubmitCheckoutArgs {
                machine: Some("demo".into()),
                email: "person@example.org".into(),
                country: "AT".into(),
                billing_address: None,
                user_reply: Some("Subscribe and pay".into()),
                question_id: started["question_id"].as_str().map(String::from),
            }))
            .await
            .unwrap(),
        );
        assert_eq!(submitted["state"], "needs_address", "{submitted}");
        let answer = svc
            .checkout_link(Parameters(CheckoutLinkArgs {
                machine: Some("demo".into()),
            }))
            .await;
        let link = json(scrub_tool_outcome(answer).unwrap());
        let expected = format!("{PUBLIC}/c/tok-1");
        assert_eq!(link["state"], "link", "{link}");
        assert_eq!(link["link_url"], expected, "{link}");
        assert!(
            link["owner_words"].as_str().unwrap().ends_with(&expected),
            "{link}"
        );
        assert!(!link.to_string().contains("[endpoint]"), "{link}");
        // The same answer with a look-alike host, another scheme or a user name loses the host.
        for bad in [
            "https://billing.orbit-link-tool.example.evil.example/c/tok-1",
            "http://billing.orbit-link-tool.example/c/tok-1",
            "https://user:pass@billing.orbit-link-tool.example/c/tok-1",
        ] {
            let text = json_pretty(&serde_json::json!({"state": "link", "link_url": bad}));
            let out =
                scrub_tool_outcome(Ok(CallToolResult::success(vec![Content::text(text)]))).unwrap();
            let out = &out.content[0].as_text().unwrap().text;
            assert!(!out.contains("billing.orbit-link-tool.example"), "{out}");
        }
        // As an error, every other endpoint goes too and the link stays.
        let err = scrub_tool_outcome(Err(McpError::internal_error(
            format!("{expected} failed after https://rpc.unrelated.example/v2/key"),
            None,
        )))
        .unwrap_err();
        assert!(err.message.starts_with(&expected), "{}", err.message);
        assert!(!err.message.contains("unrelated"), "{}", err.message);
    }

    /// A quote stub whose Basic price can change between two calls.
    #[cfg(feature = "write")]
    async fn moving_price_stub(
        basic: std::sync::Arc<std::sync::Mutex<String>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new()
            .route(
                "/v1/catalog",
                axum::routing::get(move || {
                    let amount = basic.lock().unwrap().clone();
                    async move {
                        let mut v = signed_pricing();
                        v.as_object_mut().unwrap().remove("signature");
                        v["tiers"][1]["terms"][0]["amount"] = serde_json::json!(amount);
                        let mut v = serde_json::json!({"schema_version":v["schema_version"],"curator":v["curator"],"tiers":v["tiers"]});
                        crate::packages::test_support::signed_catalog_fixture(
                            &mut v,
                            "makina-package-catalog/1/catalog",
                        );
                        axum::Json(v)
                    }
                }),
            )
            .route("/", axum::routing::post(|axum::Json(rpc):axum::Json<serde_json::Value>| async move {
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="eth_chainId" {"0x2105".to_string()} else {format!("0x{:064x}",6)}}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, server)
    }

    #[cfg(feature = "write")]
    async fn checkout_service(dir: &std::path::Path, endpoint: &str, billing: &str) -> Service {
        let svc = offline_service(dir).await;
        {
            let mut settings = svc.inner.settings.write().unwrap();
            settings.machines.get_mut("demo").unwrap().chain = "base".into();
            settings.rpc_urls.insert(
                "base".into(),
                serde_json::from_value(serde_json::json!(endpoint)).unwrap(),
            );
            settings.packages.catalog_url = Some(format!("{endpoint}/v1/catalog"));
            settings.packages.trusted_curators.insert(
                "dialectic".into(),
                crate::packages::test_support::VECTORS_ADDR.parse().unwrap(),
            );
            settings.packages.billing_url = Some(billing.to_string());
        }
        *svc.inner.providers.write().unwrap() =
            crate::chain::provider::Providers::from_settings(&svc.settings())
                .await
                .unwrap();
        {
            let mut pipeline = svc.inner.pipeline.write().unwrap();
            pipeline.settings = svc.settings();
            pipeline.providers = svc.inner.providers.read().unwrap().clone();
        }
        let safe = svc.machine_cfg("demo").unwrap().safe;
        svc.inner
            .credentials
            .store("dialectic", "dlk_checkout", endpoint, 1, Some(safe))
            .unwrap();
        svc
    }

    #[cfg(feature = "write")]
    fn tool_json(r: rmcp::model::CallToolResult) -> serde_json::Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    /// The person's "Subscribe" to the checkout's final question (the plan details above it name the price and period) is their consent to that payment: submit_checkout confirms the quote for exactly those terms itself, and terms that changed in between are asked once.
    #[cfg(feature = "write")]
    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_reply_is_payment_consent_no_second_ask() {
        use crate::tools::vat_checkout_tools::{StartCheckoutArgs, SubmitCheckoutArgs};
        let price = std::sync::Arc::new(std::sync::Mutex::new("0.002".to_string()));
        let (endpoint, server) = moving_price_stub(price.clone()).await;
        let (billing, fake) = crate::vat_checkout::tests::fake_billing().await;
        for changed in [false, true] {
            *price.lock().unwrap() = "0.002".into();
            let dir = tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap();
            let svc = checkout_service(dir.path(), &endpoint, &billing).await;
            let safe = svc.machine_cfg("demo").unwrap().safe;
            let started = tool_json(
                svc.start_checkout(Parameters(StartCheckoutArgs {
                    machine: Some("demo".into()),
                    tier: "basic".into(),
                    country: None,
                }))
                .await
                .unwrap(),
            );
            assert_eq!(started["state"], "started", "{started}");
            // The withdrawal line, then the order ask with the price the person will pay.
            // No renewal is signed here, so nothing says the payment repeats.
            assert_eq!(
                started["final_question"],
                format!(
                    "{}\n\nTo order, reply Subscribe and pay. You will pay 0.002 USDC now.",
                    crate::vat_checkout::WITHDRAWAL_LINE
                ),
                "{started}"
            );
            if changed {
                *price.lock().unwrap() = "0.003".into();
            }
            fake.submits.lock().unwrap().push_back(serde_json::json!({
                "status":"complete","attestation":vat_statement(safe, "basic"),
                "owner_words":"Done. Your details are saved."}));
            let done = tool_json(
                svc.submit_checkout(Parameters(SubmitCheckoutArgs {
                    machine: Some("demo".into()),
                    email: "person@example.org".into(),
                    country: "DE".into(),
                    billing_address: None,
                    user_reply: Some("Subscribe and pay".into()),
                    question_id: started["question_id"].as_str().map(String::from),
                }))
                .await
                .unwrap(),
            );
            assert_eq!(done["state"], "complete", "{done}");
            let payer = svc.subscription_payer("demo").unwrap();
            let review =
                crate::onboard::subscription_consent::load(&svc.settings().state_dir(), &payer)
                    .unwrap()
                    .expect("the quote is staged for the plan just accepted");
            let next = done["next"].as_str().unwrap();
            if !changed {
                // One consent: the quote is confirmed, the next step is the approval.
                assert_eq!(done["confirmed"], true, "{done}");
                assert_eq!(done["payment_consent"], "subscribe_reply", "{done}");
                assert!(
                    review.confirmed_at.is_some(),
                    "confirmed by the Subscribe reply"
                );
                assert_eq!(review.quote.terms.amount_human, "0.002");
                assert_eq!(done["payment"], serde_json::json!(review.quote.reference()));
                assert!(
                    next.contains("Don't ask") && !next.contains("After the human confirms"),
                    "{next}"
                );
                assert!(!next.contains("confirm_subscription"), "{next}");
            } else {
                // The price moved after the person said Subscribe: shown and asked once.
                assert_eq!(done["confirmed"], false, "{done}");
                assert_eq!(done["terms_changed"], true, "{done}");
                assert!(
                    review.confirmed_at.is_none(),
                    "never confirmed on old words"
                );
                assert_eq!(review.quote.terms.amount_human, "0.003");
                assert!(next.contains("confirm_subscription"), "{next}");
                assert!(next.contains("changed"), "{next}");
            }
        }
        server.abort();
    }

    #[cfg(feature = "write")]
    mod renewal_offer_tests;

    #[cfg(feature = "write")]
    mod paid_period_tests;
}

#[cfg(feature = "write")]
#[tokio::test]
async fn optimism_new_setup_refuses_without_hiding_existing_safes() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let safe = "0x0000000000000000000000000000000000000001";
    let before = svc.settings().machines.len();
    let err = svc
        .configure_safe(Parameters(ConfigureSafeArgs {
            safe: safe.into(),
            chains: Some(vec![ConfigureSafeChain {
                chain: "optimism".into(),
                rpc: Some("http://127.0.0.1:1".into()),
                module: None,
            }]),
            apply_config: Some(true),
        }))
        .await
        .unwrap_err();
    assert!(
        err.message.contains("not available in this release"),
        "{}",
        err.message
    );
    assert_eq!(svc.settings().machines.len(), before);
    let err = svc
        .run_quick_setup(Parameters(
            serde_json::from_value(serde_json::json!({"chain":"optimism"})).unwrap(),
        ))
        .await
        .unwrap_err();
    assert!(
        err.message.contains("not available in this release"),
        "{}",
        err.message
    );
    let err = svc
        .record_quick_setup_inputs(Parameters(
            serde_json::from_value(
                serde_json::json!({"chain":"optimism","signers":[safe],"threshold":1}),
            )
            .unwrap(),
        ))
        .await
        .unwrap_err();
    assert!(err.message.contains("not available in this release"));
    svc.inner.settings.write().unwrap().machines.insert("existing-op".into(),serde_json::from_value(serde_json::json!({"chain":"optimism","safe":safe,"module":"0x0000000000000000000000000000000000000002"})).unwrap());
    let result = svc.list_safes(Parameters(EmptyArgs {})).await.unwrap();
    let text = result
        .content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|c| c.text.as_str())
        .collect::<String>();
    assert!(text.contains("existing-op"));
    assert!(text.contains("optimism"));
    // Each entry carries the number `expected_chain_id` takes.
    let rows: serde_json::Value = serde_json::from_str(&text).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "existing-op")
        .unwrap();
    assert_eq!(row["chain_id"], 10, "{row}");
    assert_eq!(row["chain"], "optimism");
    assert_eq!(
        svc.settings().machines["existing-op"].safe.to_string(),
        safe
    );
    // The row stays so Manage can scope the existing Safe; setup surfaces filter on the flag.
    let row = crate::kit_chain::network_capabilities()
        .into_iter()
        .find(|n| n["chain"] == "optimism")
        .unwrap();
    assert_eq!(row["setup_retired"], true);
    assert_eq!(row["existing_safe_manage"], true);
    assert_eq!(row["new_setup_available"], false);
    assert_eq!(row["initial_setup_available"], false);
    assert!(
        !crate::onboard::surface::choose_chain_next()
            .to_lowercase()
            .contains("optimism")
    );
}

#[cfg(feature = "write")]
#[tokio::test]
async fn dashboard_policy_draft_refuses_changed_base_before_any_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let args = || crate::tools::write_tools::ProposeGlobalMandateArgs {
        based_on_proposal: None,
        carry_over: None,
        expected_base: None,
        answers: Default::default(),
        profile: None,
        accept_scope_contradiction: None,
        overrides: Default::default(),
    };
    let initial = svc.propose_global_core(args()).await.unwrap();
    let base = initial["base_fingerprint"].as_str().unwrap();
    let mut same = args();
    same.expected_base = Some(base.into());
    assert!(svc.propose_global_core(same).await.is_ok());
    let mut changed = args();
    changed.expected_base = Some("stale-base".into());
    let error = svc.propose_global_core(changed).await.unwrap_err();
    assert!(error.message.contains("changed"));
    assert!(
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .list_proposals(chrono::Utc::now().timestamp())
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn health_bridge_warnings_match_operation_disposition_without_claiming_settlement() {
    fn body(res: &CallToolResult) -> serde_json::Value {
        let rmcp::model::RawContent::Text(text) = &res.content[0].raw else {
            panic!("expected text")
        };
        serde_json::from_str(&text.text).unwrap()
    }
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    let detail=serde_json::json!({
        "bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"mainnet","dest_chain_id":1,
        "input_token":"0x0000000000000000000000000000000000000001","output_token":"0x0000000000000000000000000000000000000002",
        "input_amount":"1000","min_output_amount":"1000","output_amount":"1000","recipient":"0x0000000000000000000000000000000000000003",
        "sent_unix":now-86400,"state":"sent","attestation_status":"complete"
    }).to_string();
    for (id, status, reason) in [
        ("ordinary", "pending", None),
        (
            "untracked",
            "pending",
            Some(crate::reliability::reason_code::TRACKING_UNAVAILABLE),
        ),
        ("uncertain", "send_unconfirmed", None),
    ] {
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: id.into(),
                machine: "demo".into(),
                kind: "bridge".into(),
                status: status.into(),
                reason_code: reason.map(str::to_owned),
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: detail.clone(),
                created_unix: now - 86400,
                updated_unix: now,
            })
            .unwrap();
    }
    let health = body(
        &svc.health_check(Parameters(crate::tools::HealthCheckArgs::default()))
            .await
            .unwrap(),
    );
    let operations = body(
        &svc.list_incomplete_operations(Parameters(IncompleteOpsArgs {
            cursor: None,
            machine: None,
            since: None,
            limit: None,
            detail: None,
        }))
        .await
        .unwrap(),
    );
    let warnings = health["reliability"]["unclaimed_cctp_burns"]
        .as_array()
        .unwrap();
    assert_eq!(warnings.len(), 3);
    for warning in warnings {
        let op = operations["operations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|op| op["id"] == warning["op_id"])
            .unwrap();
        assert_eq!(warning["disposition"], op["disposition"]);
        assert_eq!(
            warning["disposition"],
            if warning["op_id"] == "ordinary" {
                "inform"
            } else {
                "notify"
            }
        );
        assert_eq!(warning["settlement_verified"], false);
        assert_eq!(warning["state"], "unreconciled_locally");
        assert_eq!(warning["last_observed_attestation_status"], "complete");
        assert!(
            warning["message"]
                .as_str()
                .unwrap()
                .contains("has not verified destination settlement")
        );
        assert!(warning.get("remedy").is_none());
    }
}

#[cfg(test)]
mod package_health_registry_availability {
    use super::*;

    async fn health(svc: &Service) -> Result<CallToolResult, McpError> {
        svc.package_health(Parameters(PackageHealthArgs {
            machine: Some("demo".into()),
        }))
        .await
    }

    #[tokio::test]
    async fn absent_and_valid_empty_registry_are_legitimate_empty_health() {
        for bytes in [None, Some(r#"{"packages":[]}"#)] {
            let dir = tempfile::tempdir().unwrap();
            let registry = dir.path().join("packages");
            std::fs::create_dir_all(&registry).unwrap();
            if let Some(bytes) = bytes {
                std::fs::write(registry.join("demo.json"), bytes).unwrap();
            }
            let svc = offline_service(dir.path()).await;
            let result = health(&svc).await.unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
            assert_eq!(body["packages"], serde_json::json!([]));
            assert_eq!(body["note"], "no packages installed on this safe");
        }
    }

    #[tokio::test]
    async fn fresh_corrupt_and_unreadable_registry_return_safe_unavailability() {
        for unreadable in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let registry = dir.path().join("packages");
            std::fs::create_dir_all(&registry).unwrap();
            let path = registry.join("demo.json");
            let corrupt = r#"{"packages":"private-test-credential"}"#;
            if unreadable {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::write(&path, corrupt).unwrap();
            }
            let svc = offline_service(dir.path()).await;
            let error = health(&svc).await.unwrap_err().to_string();
            assert!(
                error.contains("registry is unavailable") && error.contains("retry package_health"),
                "{error}"
            );
            assert!(
                !error.contains("private-test-credential")
                    && !error.contains(&dir.path().display().to_string()),
                "{error}"
            );
            assert!(!error.contains("no packages installed"));
            if unreadable {
                assert!(path.is_dir());
            } else {
                assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);
            }
        }
    }

    #[tokio::test]
    async fn corrupt_registry_after_cache_invalidation_is_not_empty_health() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        health(&svc).await.unwrap();
        let path = svc.settings().registry_dir().join("demo.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not-json").unwrap();
        assert!(
            health(&svc)
                .await
                .unwrap_err()
                .to_string()
                .contains("registry is unavailable")
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "not-json");
    }
}

/// `list_incomplete_operations` takes the same filters and paging as `list_operations` (it is the same ledger read with one predicate flipped).
#[tokio::test]
async fn the_incomplete_ledger_filters_by_safe_and_pages_like_the_full_one() {
    fn body(res: &CallToolResult) -> serde_json::Value {
        let rmcp::model::RawContent::Text(text) = &res.content[0].raw else {
            panic!("expected text")
        };
        serde_json::from_str(&text.text).unwrap()
    }
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    for (id, machine, status) in [
        ("a", "demo", "reverted"),
        ("b", "demo", "never_broadcast"),
        ("c", "other", "reverted"),
        // Closed: must never appear on this surface, whatever the filters.
        ("d", "demo", "executed"),
    ] {
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: id.into(),
                machine: machine.into(),
                kind: "manage_position".into(),
                status: status.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{}".into(),
                created_unix: now - 86_400,
                updated_unix: now,
            })
            .unwrap();
    }
    let ids = |v: &serde_json::Value| -> Vec<String> {
        v["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_string())
            .collect()
    };
    let call = |args| async {
        body(
            &svc.list_incomplete_operations(Parameters(args))
                .await
                .unwrap(),
        )
    };

    let all = call(IncompleteOpsArgs {
        cursor: None,
        machine: None,
        since: None,
        limit: None,
        detail: None,
    })
    .await;
    let mut seen = ids(&all);
    seen.sort();
    assert_eq!(seen, vec!["a", "b", "c"], "a closed row is not incomplete");
    assert_eq!(all["limit"], 500, "this surface defaults to its maximum");
    assert_eq!(all["truncated"], false);

    let one = call(IncompleteOpsArgs {
        cursor: None,
        machine: Some("demo".into()),
        since: None,
        limit: None,
        detail: None,
    })
    .await;
    let mut only_demo = ids(&one);
    only_demo.sort();
    assert_eq!(only_demo, vec!["a", "b"]);
    assert_eq!(one["safe_filter"], "demo");

    // Paging: one row at a time, and the cursor carries the same filter.
    let first = call(IncompleteOpsArgs {
        cursor: None,
        machine: Some("demo".into()),
        since: None,
        limit: Some(1),
        detail: None,
    })
    .await;
    assert_eq!(ids(&first).len(), 1);
    assert_eq!(first["truncated"], true);
    let cursor = first["next_cursor"].as_str().unwrap().to_string();
    let second = call(IncompleteOpsArgs {
        cursor: Some(cursor.clone()),
        machine: Some("demo".into()),
        since: None,
        limit: Some(1),
        detail: None,
    })
    .await;
    let mut paged = ids(&first);
    paged.extend(ids(&second));
    paged.sort();
    assert_eq!(
        paged,
        vec!["a", "b"],
        "paging must not drop or repeat a row"
    );

    // A cursor is scoped to the filters that issued it: reusing this one under
    // a different safe would silently answer about a window it never covered.
    assert!(
        svc.list_incomplete_operations(Parameters(IncompleteOpsArgs {
            cursor: Some(cursor),
            machine: None,
            since: None,
            limit: Some(1),
            detail: None,
        }))
        .await
        .is_err(),
        "a cursor must not survive a filter change"
    );
}

/// An action attempt that never reached the chain leaves the open list; one that may have, or that
/// other work recorded, stays. `detail: true` lists them all.
#[tokio::test]
async fn attempts_that_never_reached_the_chain_leave_the_open_list() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    for (id, kind, status, tx) in [
        ("sim", "execute", "sim_failed", None),
        ("pre", "swap", "precondition_missing", None),
        ("deny", "execute", "policy_denied", None),
        ("expired", "execute", "review_expired", None),
        ("nonce", "bridge", "never_broadcast", None),
        // May have gone out, or did: stays.
        ("rpc", "execute", "rpc_unavailable", None),
        ("rev", "execute", "reverted", Some("0x01")),
        ("wait", "bridge", "pending", Some("0x02")),
        // Not from the agent's own action call: stays.
        (
            "sweep",
            "hyperliquid_protective_order",
            "precondition_missing",
            None,
        ),
    ] {
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: id.into(),
                machine: "demo".into(),
                kind: kind.into(),
                status: status.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: tx.map(str::to_owned),
                detail_json: "{}".into(),
                created_unix: now - 60,
                updated_unix: now,
            })
            .unwrap();
    }
    let svc = &svc;
    let call = |detail| async move {
        let r = svc
            .list_incomplete_operations(Parameters(IncompleteOpsArgs {
                cursor: None,
                machine: None,
                since: None,
                limit: None,
                detail,
            }))
            .await
            .unwrap();
        let rmcp::model::RawContent::Text(t) = &r.content[0].raw else {
            panic!("text")
        };
        serde_json::from_str::<serde_json::Value>(&t.text).unwrap()
    };
    let ids = |v: &serde_json::Value| -> Vec<String> {
        let mut ids: Vec<String> = v["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        ids
    };
    let short = call(None).await;
    assert_eq!(ids(&short), vec!["rev", "rpc", "sweep", "wait"]);
    assert_eq!(short["never_sent_left_out"], 5);
    assert_eq!(short["count"], 4);
    let full = call(Some(true)).await;
    assert_eq!(ids(&full).len(), 9);
    assert_eq!(full["never_sent_left_out"], 0);
    // The rows themselves are unchanged.
    let row = svc
        .inner
        .indexer
        .lock()
        .unwrap()
        .get_operation("sim")
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "sim_failed");
}

/// A Service on Base whose governing package declares a request-then-collect exit on the fixture's position, with a recorded withdrawal and a cached snapshot holding that position. `rpc` is the provider the readiness probe (and any live read) talks to.
#[cfg(feature = "write")]
async fn collect_service(dir: &std::path::Path, rpc: String) -> Service {
    use crate::pending_collect::test_support::{POS, install_async_fixture};
    let svc = offline_service_with(dir, |s| {
        s.rpc_urls
            .insert("base".into(), crate::settings::Endpoints::One(rpc));
        let m = s.machines.get_mut("demo").unwrap();
        m.chain = "base".into();
        m.rootfile = Some(crate::settings::RootfileSource::Local(
            format!(
                "{}/tests/fixtures/base_rootfile.toml",
                env!("CARGO_MANIFEST_DIR")
            )
            .into(),
        ));
        m.operator_address = Some(
            "0x28C6c06298d514Db089934071355E5743bf21d60"
                .parse()
                .unwrap(),
        );
        install_async_fixture(s);
    })
    .await;
    crate::pending_collect::PendingCollectStore::under(&svc.settings().state_dir())
        .record(
            "demo",
            crate::pending_collect::PendingCollect {
                position_id: POS.into(),
                instruction_key: "made-up-key".into(),
                request_verb: "redeem_vault_relative".into(),
                collect_verb: "emergency_redeem_vault_v2".into(),
                requested_unix: 1,
            },
        )
        .unwrap();
    let guardrails = crate::portfolio::Guardrails {
        operating_mode: "OPEN".into(),
        paused: false,
        suspended: false,
        max_swap_loss_bps: 30,
        max_pos_increase_loss_bps: 50,
        max_pos_decrease_loss_bps: 50,
        instr_cooldown_s: Some(0),
        root: "0xabc".into(),
        root_matches_local_rootfile: crate::portfolio::RootMatch::Known(true),
    };
    let positions = serde_json::json!([{"position_id":POS,
        "label":"morpho.account_vault.Gauntlet WETH Balanced",
        "description":"Gauntlet WETH Balanced","value":"1","is_debt":false,"group_id":"0",
        "last_accounted_block":100}]);
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 100,
            ts_unix: chrono::Utc::now().timestamp() - 30,
            nav: "42.00".into(),
            nav_currency: "USDC".into(),
            positions_json: positions.to_string(),
            balances_json: "[]".into(),
            guardrails_json: serde_json::to_string(&guardrails).unwrap(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        })
        .unwrap();
    svc
}

#[cfg(feature = "write")]
fn collect_state_of(
    doc: &crate::portfolio::PortfolioDoc,
) -> Option<crate::pending_collect::CollectState> {
    doc.positions[0].display.collect.as_ref().map(|c| c.state)
}

/// The default read (`fresh=false`) served from a healthy background snapshot still checks readiness, so a recorded withdrawal whose collect would succeed reads `ready`.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_read_from_a_healthy_snapshot_still_checks_a_recorded_withdrawal() {
    let dir = tempfile::tempdir().unwrap();
    let rpc = crate::pending_collect::test_support::stub_rpc("ok").await;
    let svc = collect_service(dir.path(), rpc).await;
    let doc = svc
        .portfolio_for("demo", false)
        .await
        .expect("cached serve");
    assert_eq!(
        collect_state_of(&doc),
        Some(crate::pending_collect::CollectState::Ready)
    );
}

/// A snapshot served because the background poll is failing is a failed live read: nothing is probed (even though this provider would answer), and the recorded withdrawal reads `unknown`.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_read_while_the_poll_is_failing_never_probes() {
    let dir = tempfile::tempdir().unwrap();
    let rpc = crate::pending_collect::test_support::stub_rpc("ok").await;
    let svc = collect_service(dir.path(), rpc).await;
    svc.inner.poll_status.lock().unwrap().insert(
        "demo".into(),
        crate::portfolio::poller::PollStatus {
            consecutive_failures: 2,
            last_error: Some("timeout".into()),
            last_success_unix: None,
            next_poll_unix: 0,
            rpc_unreachable: true,
        },
    );
    let doc = svc
        .portfolio_for("demo", false)
        .await
        .expect("cached serve");
    assert!(
        doc.warnings
            .iter()
            .any(|w| w.starts_with("Showing your last saved balances from "))
            && doc
                .warnings
                .iter()
                .all(|w| !w.contains("timeout") && !w.contains("consecutive")),
        "{:?}",
        doc.warnings
    );
    assert_eq!(
        collect_state_of(&doc),
        Some(crate::pending_collect::CollectState::Unknown)
    );
}

/// `fresh=true` whose live read fails falls back to the snapshot, and that fallback never probes: the recorded withdrawal reads `unknown`, though this provider would answer the collect.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_read_whose_live_read_failed_never_probes() {
    let dir = tempfile::tempdir().unwrap();
    let rpc = crate::pending_collect::test_support::stub_rpc("ok").await;
    let svc = collect_service(dir.path(), rpc).await;
    let doc = svc.portfolio_for("demo", true).await.expect("must degrade");
    assert!(
        doc.warnings
            .iter()
            .any(|w| w.starts_with("Showing your last saved balances from ")),
        "the live read was expected to fail against the stub: {:?}",
        doc.warnings
    );
    assert!(
        doc.warnings.iter().all(|w| !w.contains("://")),
        "{:?}",
        doc.warnings
    );
    assert_eq!(
        collect_state_of(&doc),
        Some(crate::pending_collect::CollectState::Unknown)
    );
}

/// Every agent reads these instructions at connect. Writes act on the live chain by default; a practice run happens only in developer mode, and the instructions never say writes fall back to a fork.
#[cfg(feature = "write")]
#[tokio::test]
async fn the_server_instructions_say_live_is_the_default() {
    use rmcp::ServerHandler;
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let text = svc.get_info().instructions.unwrap_or_default();
    assert!(!text.contains("dev fork"), "{text}");
    assert!(!text.contains("otherwise writes target"), "{text}");
    assert!(text.contains("live chain by default"), "{text}");
    assert!(text.contains("developer mode"), "{text}");
    assert!(text.contains("ran_on"), "{text}");
    // A lone agent is pointed at the unattended guide section.
    assert!(text.contains("Running unattended"), "{text}");
    assert!(text.contains("renew_subscription once a day"), "{text}");
}

#[test]
fn a_price_setting_conflict_refuses_with_a_plain_sentence() {
    assert!(super::aggregator_conflict_refusal(&[]).is_none());
    let e = super::aggregator_conflict_refusal(&[crate::onboard::AggregatorConflict {
        aggregator: alloy::primitives::Address::repeat_byte(0x5f),
        writers: vec![("a".into(), 3600), ("b".into(), 4500)],
    }])
    .unwrap();
    assert_eq!(e.data.unwrap()["code"], "package_price_setting_conflict");
    assert!(
        !e.message.contains("aggregator"),
        "plain words: {}",
        e.message
    );
}

/// Two selected packages declaring one price source with different ages reach `plan_calls`' output, and the refusal every compose and generate call site applies to it fires; Orbit picks neither.
#[test]
fn conflicting_declared_routes_make_compose_and_generate_refuse() {
    use crate::packages::{ReqCall, RuntimeRequirement};
    use crate::setup::{CheckStatus, requirements::Requirement};
    const SHARED: &str = "0x7e860098F58bBFC8648a4311b374B1D669a2bc6B";
    let route = |index: usize, token: &str, age: &str| Requirement::Declared {
        package_id: format!("dialectic/pkg-{index}"),
        index,
        lane: None,
        suspect_vault_share: false,
        req: RuntimeRequirement {
            req_type: "feed_route".into(),
            who: "safe_owner".into(),
            description: None,
            check: ReqCall {
                target: None,
                fn_sig: "isFeedRouteRegistered(address)".into(),
                args: vec![token.into()],
                expect: Some("true".into()),
            },
            set: Some(ReqCall {
                target: None,
                fn_sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
                args: vec![
                    token.into(),
                    SHARED.into(),
                    age.into(),
                    "0x0000000000000000000000000000000000000000".into(),
                    "0".into(),
                ],
                expect: None,
            }),
            suggested: None,
        },
    };
    let settings = crate::setup::requirements::tests_support::demo_settings(false);
    let cfg = &settings.machines["demo"];
    let plan_for = |ages: [&str; 2]| {
        crate::onboard::plan_calls(
            "demo",
            cfg,
            Some(true),
            None,
            None,
            &[
                (
                    route(0, "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", ages[0]),
                    CheckStatus::Missing,
                ),
                (
                    route(1, "0x4200000000000000000000000000000000000006", ages[1]),
                    CheckStatus::Missing,
                ),
            ],
            &Default::default(),
            false,
            &[],
            &Default::default(),
            &Default::default(),
            &crate::chain::module_factory::CreationRoute::Restricted,
            &crate::onboard::setup_batch::ModulePrediction::NotRead,
        )
    };
    let agreeing = plan_for(["86400", "86400"]);
    assert_eq!(agreeing.calls.len(), 2, "{agreeing:?}");
    assert!(super::aggregator_conflict_refusal(&agreeing.aggregator_conflicts).is_none());
    let conflicting = plan_for(["3600", "86400"]);
    assert_eq!(conflicting.aggregator_conflicts.len(), 1, "{conflicting:?}");
    let refusal = super::aggregator_conflict_refusal(&conflicting.aggregator_conflicts)
        .expect("compose and generate refuse");
    assert_eq!(
        refusal.data.unwrap()["code"],
        "package_price_setting_conflict"
    );
}

/// Every refusal that returns a next step returns arguments the named tool accepts. A tool that is not listed here fails the test, so a new next step must be added to the table.
#[cfg(feature = "write")]
#[tokio::test]
async fn every_next_step_in_a_refusal_parses_as_the_named_tools_arguments() {
    use crate::onboard::setup_plan::{self, SetupStage};
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let settings = svc.settings();
    let who = setup_plan::stage_who(&settings, "mainnet", "demo");
    let mut steps: Vec<serde_json::Value> = Vec::new();
    for stage in [
        SetupStage::BeforeReview,
        SetupStage::CompleteWithoutRoot,
        SetupStage::BoundInitialBatch,
        SetupStage::Rooted,
    ] {
        for who in [None, Some(&who)] {
            steps.push(setup_plan::stage_remedy_for(stage, "mainnet", who).next_action);
            steps.push(
                setup_plan::stage_refusal_data_for(stage, "mainnet", who)["next_action"].clone(),
            );
            let e = super::compose_tools::checkout_zero_root_refusal(stage, "mainnet", who);
            steps.push(e.data.unwrap()["next_action"].clone());
        }
    }
    let plan = setup_plan::SetupPlan {
        package_ids: vec!["dialectic/starter-kit".into()],
        proposal_transport: setup_plan::ProposalTransport::OwnerExport,
    };
    let e = super::onboard_tools::first_root_refusal("x", "demo", &plan);
    steps.push(e.data.unwrap()["next_action"].clone());
    // The reviewed-batch next steps.
    steps.push(super::finalize_setup::review_exists_next_action(
        &super::finalize_setup::ReviewedBatchStatusArgs {
            safe: "demo".into(),
            expected_safe: settings.machines["demo"].safe,
            expected_chain_id: 1,
            safe_tx_hash: alloy::primitives::B256::repeat_byte(7),
        },
    ));
    steps.push(super::finalize_setup::no_active_root_next_action("mainnet"));
    // The settings-only route for an unchanged root.
    let missing = crate::onboard::PlannedCalls {
        module_refusal: None,
        calls: vec![crate::owner_tx::OwnerCall {
            to: settings.machines["demo"].module,
            sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
            args: vec![],
            summary: "Price route for USDC".into(),
        }],
        covered: vec![],
        notes: vec![],
        dropped: vec![],
        nothing_to_do: false,
        aggregator_conflicts: vec![],
        cooldown_choice_needed: false,
        cooldown_unreadable: false,
    };
    let answer = super::compose_tools::with_settings_only_draft_args(
        super::compose_tools::settings_only_answer(
            "0x01",
            settings.machines["demo"].module,
            &missing,
        ),
        "demo",
        &settings.machines["demo"],
        1,
        vec!["dialectic/starter-kit".into()],
        None,
        None,
        None,
        None,
    );
    steps.push(answer["next_action"].clone());
    for step in steps {
        let tool = step["tool"].as_str().unwrap().to_owned();
        let mut args = step["args"].clone();
        for field in step["fill_in"].as_array().into_iter().flatten() {
            let field = field.as_str().unwrap();
            args[field] = if field == "expected_revision" {
                serde_json::json!(0)
            } else {
                serde_json::json!([])
            };
        }
        // Through the identity boundary, as every surface calls it.
        let normalized =
            super::identity_compat::normalize(|| settings.clone(), &tool, None, args.as_object());
        assert!(
            normalized.refusal.is_none(),
            "{tool}: {:?}: {step}",
            normalized.refusal
        );
        let args = serde_json::Value::Object(normalized.args.unwrap_or_default());
        let parsed = match tool.as_str() {
            "select_setup_packages" => serde_json::from_value::<
                super::package_selection_tools::SelectSetupPackagesArgs,
            >(args)
            .map(|_| ()),
            "run_quick_setup" => {
                serde_json::from_value::<super::write_tools::RunQuickSetupArgs>(args).map(|_| ())
            }
            "compose_root" => serde_json::from_value::<super::ComposeRootArgs>(args).map(|_| ()),
            "get_reviewed_batch_status" => {
                serde_json::from_value::<super::finalize_setup::ReviewedBatchStatusArgs>(args)
                    .map(|_| ())
            }
            "update_checkout_draft" => {
                serde_json::from_value::<super::checkout_tools::UpdateArgs>(args).map(|_| ())
            }
            other => panic!("add `{other}` to the next-step table"),
        };
        parsed.unwrap_or_else(|e| panic!("{tool}: {e}: {step}"));
    }
}

/// A second live agent app on one Orbit is a legitimate setup, not a fault: the observer says who acts, and nothing tells the agent to stop or kill anything.
#[tokio::test]
async fn a_live_second_host_is_informational_and_names_the_acting_server() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    // Same version as this build: two agent apps on one Orbit (a different version is blocking; see the tests below).
    std::fs::write(
        dir.path().join("kit.lock"),
        format!(
            r#"{{"kind":"mcp","pid":1,"version":"{}"}}"#,
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    let now = chrono::Utc::now().timestamp();
    // Published by the acting holder itself: `<unix> <holder pid>`.
    crate::reliability::beat_stamped(
        &crate::reliability::heartbeat_dir_in(dir.path()),
        crate::reliability::FEED_POLL_HEARTBEAT,
        now - 42,
        1,
    );
    svc.record_role(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: String::new(),
    });

    let entries = svc.blocking_entries();
    let role = entries
        .iter()
        .find(|e| e["what"] == "instance_role")
        .expect("the observing role is still reported");
    assert_eq!(role["status"], "informational", "{role}");
    let text = role.to_string().to_lowercase();
    assert!(!text.contains("kill"), "never suggest killing: {text}");

    let report = svc.instance_report();
    assert_eq!(report["role"], "observing");
    assert_eq!(report["acting_pid"], 1);
    assert_eq!(report["acting_kind"], "mcp");
    assert_eq!(report["acting_version"], env!("CARGO_PKG_VERSION"));
    let age = report["last_feed_poll_age_s"]
        .as_i64()
        .expect("age read from the acting process");
    assert!((42..=60).contains(&age), "{report}");
}

/// After an upgrade, an app opened before it keeps the older Orbit acting. That is blocking, names both versions, and says what fixes it, never "nothing to fix", and never that the agent stops a process itself.
#[tokio::test]
async fn an_older_acting_orbit_after_an_upgrade_is_blocking_with_a_remedy_that_works() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    // A live agent app (kind mcp) still running the older build.
    std::fs::write(
        dir.path().join("kit.lock"),
        r#"{"kind":"mcp","pid":1,"version":"0.0.1"}"#,
    )
    .unwrap();
    svc.record_role(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: String::new(),
    });
    let entries = svc.blocking_entries();
    let roles: Vec<_> = entries
        .iter()
        .filter(|e| e["what"] == "instance_role")
        .collect();
    assert_eq!(roles.len(), 1, "one role entry: {entries:?}");
    let role = roles[0];
    assert_eq!(role["status"], "blocking", "{role}");
    assert_eq!(role["acting_version"], "0.0.1");
    assert_eq!(role["this_version"], env!("CARGO_PKG_VERSION"));
    let remedy = role["remedy"].as_str().unwrap();
    assert!(remedy.contains("close or restart the app"), "{remedy}");
    assert!(remedy.contains("takes over by itself"), "{remedy}");
    let text = role.to_string();
    assert!(!text.contains("nothing to fix"), "{text}");
    assert!(!text.to_lowercase().contains("kill"), "{text}");
    assert!(
        role["consequence"]
            .as_str()
            .unwrap()
            .contains("older Orbit (0.0.1)"),
        "{role}"
    );

    // This process is the older one: restart this app.
    std::fs::write(
        dir.path().join("kit.lock"),
        r#"{"kind":"mcp","pid":1,"version":"999.0.0"}"#,
    )
    .unwrap();
    let entries = svc.blocking_entries();
    let role = entries
        .iter()
        .find(|e| e["what"] == "instance_role")
        .unwrap();
    assert_eq!(role["status"], "blocking", "{role}");
    assert!(
        role["remedy"]
            .as_str()
            .unwrap()
            .contains("restart this app"),
        "{role}"
    );
}

/// The feed-poll age is attributed: a file another process published (an
/// earlier holder, a different pid) or a legacy unstamped file never lends
/// its age to the current acting server.
#[tokio::test]
async fn an_observer_shows_no_feed_age_from_another_or_an_unstamped_publisher() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    std::fs::write(
        dir.path().join("kit.lock"),
        r#"{"kind":"mcp","pid":1,"version":"0.1.1"}"#,
    )
    .unwrap();
    svc.record_role(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: String::new(),
    });
    let hb = crate::reliability::heartbeat_dir_in(dir.path());
    let now = chrono::Utc::now().timestamp();

    // Stamped by a different pid: not the acting server's answer.
    crate::reliability::beat_stamped(&hb, crate::reliability::FEED_POLL_HEARTBEAT, now - 5, 2);
    let report = svc.instance_report();
    assert_eq!(report["acting_pid"], 1);
    assert!(report["last_feed_poll_age_s"].is_null(), "{report}");

    // A legacy bare-number file: unattributed, so no age.
    crate::reliability::beat(&hb, crate::reliability::FEED_POLL_HEARTBEAT, now - 5);
    let report = svc.instance_report();
    assert!(report["last_feed_poll_age_s"].is_null(), "{report}");
}

/// Non-vacuity: a holder of unknown kind (a one-shot CLI, an older build) is still reported as blocking.
#[tokio::test]
async fn an_observer_behind_an_unknown_holder_stays_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    std::fs::write(dir.path().join("kit.lock"), "1").unwrap();
    svc.record_role(crate::single_instance::Role::Observing {
        holder_pid: 1,
        reason: String::new(),
    });
    let entries = svc.blocking_entries();
    let role = entries
        .iter()
        .find(|e| e["what"] == "instance_role")
        .unwrap();
    assert_eq!(role["status"], "blocking", "{role}");
    assert!(!role.to_string().to_lowercase().contains("kill"), "{role}");
}

#[tokio::test]
async fn the_acting_server_reports_itself_and_publishes_its_last_feed_poll() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    // The age comes from the same installed feeds health_check.feeds reports, so the feed's package is installed here.
    install_usd_yield_feed(&svc);
    svc.inner.feed.insert_package_for_test(
        "demo",
        "dialectic/usd-yield",
        crate::feed::MachineFeed {
            last_contact_unix: Some(now - 7),
            ..Default::default()
        },
    );
    svc.record_role(crate::single_instance::Role::Acting {
        lock_path: dir.path().join("kit.lock"),
    });
    assert_eq!(svc.last_feed_poll_unix(), Some(now - 7));
    let report = svc.instance_report();
    assert_eq!(report["role"], "acting");
    assert_eq!(report["acting_pid"], std::process::id());
    assert!(report["last_feed_poll_age_s"].as_i64().unwrap() >= 7);

    svc.publish_feed_poll_once();
    let age = crate::reliability::heartbeat_age(
        &crate::reliability::heartbeat_dir_in(dir.path()),
        crate::reliability::FEED_POLL_HEARTBEAT,
        chrono::Utc::now().timestamp(),
    );
    assert!(
        age.is_some_and(|a| a >= 7),
        "observers read this file: {age:?}"
    );
}

/// An installed feed-bearing package on `demo` (mainnet).
fn install_usd_yield_feed(svc: &Service) {
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
    let mut v = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:1"));
    let chain = v["chains"]["8453"].take();
    v["chains"] = serde_json::json!({ "1": chain });
    v["metadata"]["chains"] = serde_json::json!([1]);
    sign_manifest(&mut v, VECTORS_KEY);
    let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
}

/// One source of truth: `instance.last_feed_poll_age_s` is the youngest `last_answer_age_s` among `health_check.feeds` rows; a cached feed for a package that is not installed (no row) does not count.
#[tokio::test]
async fn the_instance_feed_age_is_the_youngest_feeds_row() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    svc.record_role(crate::single_instance::Role::Acting {
        lock_path: dir.path().join("kit.lock"),
    });
    // Not installed: no feeds row, so no age.
    svc.inner.feed.insert_package_for_test(
        "demo",
        "dialectic/not-installed",
        crate::feed::MachineFeed {
            last_contact_unix: Some(now - 3),
            ..Default::default()
        },
    );
    assert!(svc.feed_health(now).is_empty());
    assert!(svc.instance_report()["last_feed_poll_age_s"].is_null());

    install_usd_yield_feed(&svc);
    svc.inner.feed.insert_package_for_test(
        "demo",
        "dialectic/usd-yield",
        crate::feed::MachineFeed {
            last_contact_unix: Some(now - 9),
            last_success_unix: Some(now - 40),
            ..Default::default()
        },
    );
    let rows = svc.feed_health(now);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["last_answer_age_s"], 9, "{rows:?}");
    assert_eq!(rows[0]["age_s"], 40, "data age is unchanged");
    let age = svc.instance_report()["last_feed_poll_age_s"]
        .as_i64()
        .unwrap();
    assert!((9..=11).contains(&age), "{age}");
}

/// A chain whose simulator cannot be found is a named blocker with a command that installs the version Orbit is tested with.
#[cfg(feature = "write")]
#[tokio::test]
async fn health_check_flags_a_missing_fork_backend_per_chain() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-such-anvil");
    let svc = offline_service_with(dir.path(), |s| {
        s.fork.anvil_path = Some(missing.clone());
        s.fork.probe = "off".into();
    })
    .await;
    let res = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&tool_text(&res)).unwrap();
    let rows = body["fork_backend"]
        .as_array()
        .expect("one row per configured chain");
    assert!(
        rows.iter()
            .any(|r| r["chain"] == "mainnet" && r["status"] == "missing"),
        "{rows:?}"
    );
    let blocker = body["blocking"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["what"] == "fork_backend")
        .expect("a missing simulator blocks");
    let remedy = blocker["remedy"].as_str().unwrap();
    assert!(
        remedy.contains(crate::fork_diagnosis::TESTED_ANVIL_TAG),
        "{remedy}"
    );
    assert!(
        !blocker.to_string().contains(&missing.display().to_string()),
        "no host path"
    );
}

/// A keyed RPC URL in the config, with connection errors forced through several tools over the real MCP dispatch (`cli::call_tool`): the key appears in no tool result, no error and no captured log line.
/// Covers the error Display, the makinax conversion, the call_tool exit, the fork diagnosis in health_check and the log writer.
#[cfg(feature = "write")]
#[tokio::test(flavor = "current_thread")]
async fn a_keyed_endpoint_leaks_through_no_tool_and_no_log() {
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    const PATH_KEY: &str = "CovPathKey0123456789xyz";
    const QUERY_KEY: &str = "CovQueryKey9876543210ab";
    const FORK_KEY: &str = "CovForkKey5555666677778";
    let keys = [PATH_KEY, QUERY_KEY, FORK_KEY];
    let leaks = |text: &str| {
        let lower = text.to_ascii_lowercase();
        keys.iter()
            .find(|k| lower.contains(&k.to_ascii_lowercase()))
            .copied()
    };

    let dir = tempfile::tempdir().unwrap();
    let base = offline_service(dir.path()).await.settings();
    let mut settings = base.clone();
    // Port 9 refuses: every read fails with reqwest's "error sending request
    // for url (<the whole URL>)".
    let keyed = format!("http://127.0.0.1:9/v2/{PATH_KEY}?apikey={QUERY_KEY}");
    settings.rpc_urls = toml::from_str(&format!("mainnet = \"{keyed}\"")).unwrap();
    settings.fork.source_rpc_urls = [(
        "mainnet".to_string(),
        format!("https://cov-node.quiknode.invalid/{FORK_KEY}/"),
    )]
    .into();
    settings.fork.anvil_path = Some(dir.path().join("no-such-anvil"));
    settings.fork.timeout_ms = 500;
    settings.fork.retries = 0;
    assert_hermetic(&settings, dir.path());

    let raw_call = serde_json::json!({
        "kind": "raw",
        "to": "0x0000000000000000000000000000000000000002",
        "data": "0x"
    });
    let calls: Vec<(&str, serde_json::Value)> = vec![
        ("health_check", serde_json::json!({})),
        ("export_module_state", serde_json::json!({"safe": "demo"})),
        ("verify_setup", serde_json::json!({"safe": "demo"})),
        ("get_portfolio", serde_json::json!({"safe": "demo"})),
        (
            "simulate_action",
            serde_json::json!({
                "safe": "demo",
                "call": raw_call,
                "from": "0x0000000000000000000000000000000000000003"
            }),
        ),
        (
            "execute_action",
            serde_json::json!({
                "safe": "demo",
                "call": raw_call,
                "sim_receipt": "sr_cov",
                "idempotency_key": "cov-1"
            }),
        ),
    ];

    let buf = Buf(Arc::new(Mutex::new(Vec::new())));
    let sink = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(crate::redact::ScrubbingMakeWriter(move || sink.clone()))
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    // Controls: the capture is live, and a raw keyed line is scrubbed by the
    // writer itself (not merely absent).
    tracing::warn!("coverage-control error sending request for url ({keyed})");

    let mut answered = 0;
    let mut redacted = 0;
    for (tool, args) in calls {
        let out = crate::cli::call_tool(settings.clone(), tool, args).await;
        let text = match &out {
            Ok(v) => v.to_string(),
            Err(e) => e.clone(),
        };
        assert!(!text.is_empty(), "{tool} said nothing");
        answered += 1;
        if text.contains("[endpoint]") || text.contains("your Ethereum endpoint") {
            redacted += 1;
        }
        assert_eq!(leaks(&text), None, "{tool} leaked a key: {text}");
    }
    assert_eq!(answered, 6);
    // Not vacuous: the failures did carry the endpoint, and it was replaced.
    assert!(redacted >= 2, "no answer named the endpoint at all");

    drop(_guard);
    let captured = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        captured.contains("coverage-control"),
        "the log capture is not live: {captured}"
    );
    assert_eq!(
        leaks(&captured),
        None,
        "a log line leaked a key: {captured}"
    );
}

/// At the tool-call exit, an onboarding batch whose calldata and hash contain a configured secret (as hex) comes out byte-identical while every other string is scrubbed; a batch that would carry the secret in text is refused, never altered.
#[test]
fn the_tool_exit_never_rewrites_a_batch_the_owner_signs() {
    let seg = "deadbeef0000000000000000feedface1234";
    crate::redact::register_endpoint(&format!("https://exit.example.org/v2/{seg}"), None);
    let data = format!("0x6a761202{seg}00000000000000000000000000000000000000000000000000000001");
    let body = super::json_pretty(&serde_json::json!({
        "tx_builder_json": {"transactions": [{"to": "0x0000000000000000000000000000000000000002", "data": data, "value": "0"}]},
        "safe_tx_hash": format!("0x{seg}0000000000000000000000000000"),
        "next": format!("rpc https://exit.example.org/v2/{seg} was slow; attach the batch"),
    }));
    let ok = scrub_tool_outcome(Ok(CallToolResult::success(vec![Content::text(
        body.clone(),
    )])))
    .unwrap();
    let text = tool_text_any(&ok);
    let expected = body.replace(
        &format!("rpc https://exit.example.org/v2/{seg} was slow"),
        "rpc [endpoint] was slow",
    );
    assert_eq!(text, expected, "only the message changed");

    let err = scrub_tool_outcome(Err(McpError::invalid_params(
        format!("failed at https://exit.example.org/v2/{seg}"),
        Some(serde_json::json!({"calldata": data, "error": format!("echo {seg}")})),
    )))
    .unwrap_err();
    assert!(!err.message.contains(seg), "{}", err.message);
    let d = err.data.unwrap();
    assert_eq!(d["calldata"], data.as_str(), "error data payload untouched");
    assert!(!d["error"].as_str().unwrap().contains(seg));

    // A batch that would carry the secret in its non-hex text is withheld,
    // with a sentence that stays true after a broadcast; no panic.
    let leaky = super::json_pretty(&serde_json::json!({
        "tx_builder_json": {
            "meta": {"description": format!("from https://exit.example.org/v2/{seg}")},
            "transactions": [{"to": "0x0000000000000000000000000000000000000002", "value": "0", "data": data}],
        },
    }));
    let refused =
        scrub_tool_outcome(Ok(CallToolResult::success(vec![Content::text(leaky)]))).unwrap_err();
    assert!(
        refused.message.contains("was withheld"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("may already have run"),
        "{}",
        refused.message
    );
    assert!(!refused.message.contains(seg));

    // An error inside a generic `batch` wrapper of a broadcasting tool's answer is scrubbed, never withheld.
    let corridor = super::json_pretty(&serde_json::json!({
        "ok": true,
        "corridor": {"batch": {"ok": false, "error": format!("Safe.nonce(): error sending request for url (https://exit.example.org/v2/{seg})")}},
    }));
    let ok = scrub_tool_outcome(Ok(CallToolResult::success(vec![Content::text(corridor)])))
        .expect("scrubbed, not withheld");
    let text = tool_text_any(&ok);
    assert!(!text.contains(seg), "{text}");
    assert!(text.contains("Safe.nonce()"), "{text}");
}

fn tool_text_any(res: &CallToolResult) -> String {
    res.content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
        .expect("text content")
}

/// Every tool in tools/list, called over the real dispatch against a config whose RPC (and fork source) carry keys and fail, answers without any key, in results and errors alike; and no captured log line carries one.
#[tokio::test(flavor = "current_thread")]
async fn no_tool_in_the_list_leaks_a_keyed_endpoint() {
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    const PATH_KEY: &str = "AllToolsPathKey0123456789";
    const QUERY_KEY: &str = "AllToolsQueryKey987654321";
    const FORK_KEY: &str = "AllToolsForkKey5555666677";
    // A second endpoint with a key shorter than a layer-1 piece.
    const SHORT_KEY: &str = "Shrt9kQ";
    let keys = [PATH_KEY, QUERY_KEY, FORK_KEY, SHORT_KEY];
    let leak = |text: &str| {
        let lower = text.to_ascii_lowercase();
        keys.iter()
            .find(|k| lower.contains(&k.to_ascii_lowercase()))
            .copied()
    };

    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let mut settings = svc.settings();
    let keyed = format!("http://127.0.0.1:9/v2/{PATH_KEY}?apikey={QUERY_KEY}");
    settings.rpc_urls = toml::from_str(&format!(
        "mainnet = [\"{keyed}\", \"http://127.0.0.1:9/{SHORT_KEY}\"]"
    ))
    .unwrap();
    settings.fork.source_rpc_urls = [(
        "mainnet".to_string(),
        format!("https://all-tools.quiknode.invalid/{FORK_KEY}/"),
    )]
    .into();
    settings.fork.anvil_path = Some(dir.path().join("no-such-anvil"));
    settings.fork.timeout_ms = 500;
    settings.fork.retries = 0;
    assert_hermetic(&settings, dir.path());
    let tools: Vec<String> = Service::new(settings.clone())
        .await
        .unwrap()
        .tool_router
        .list_all()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(tools.len() > 50, "tools/list is too short: {}", tools.len());
    // The makinax pass-through tools are in the list too.
    assert!(tools.iter().any(|t| t == "get_module_state"), "{tools:?}");

    let buf = Buf(Arc::new(Mutex::new(Vec::new())));
    let sink = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(crate::redact::ScrubbingMakeWriter(move || sink.clone()))
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    tracing::warn!("all-tools-control {keyed}");

    // Tools that act on the host rather than on Orbit's state are not run here: `self_update` downloads a release and installs it under the user's home, and `open_owner_wizard` opens a browser.
    // Neither reads an RPC; their redaction is the same exit every tool takes.
    const HOST_ONLY: [&str; 2] = ["self_update", "open_owner_wizard"];
    assert!(
        tools.iter().any(|x| x == "self_update"),
        "self_update was renamed: update HOST_ONLY"
    );
    // The read-write build's browser tool is pinned too.
    if cfg!(feature = "write") {
        assert!(
            tools.iter().any(|x| x == "open_owner_wizard"),
            "open_owner_wizard was renamed: update HOST_ONLY"
        );
    }
    let mut redacted = 0;
    for tool in tools.iter().filter(|t| !HOST_ONLY.contains(&t.as_str())) {
        for args in [serde_json::json!({}), serde_json::json!({"safe": "demo"})] {
            let out = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                crate::cli::call_tool(settings.clone(), tool, args),
            )
            .await;
            let Ok(out) = out else { continue };
            let text = match out {
                Ok(v) => v.to_string(),
                Err(e) => e,
            };
            assert_eq!(leak(&text), None, "{tool} leaked a key: {text}");
            if text.contains("[endpoint]") || text.contains("your Ethereum endpoint") {
                redacted += 1;
            }
        }
    }
    drop(guard);
    assert!(
        redacted >= 3,
        "no tool reached the keyed endpoint: the test is vacuous"
    );
    let captured = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        captured.contains("all-tools-control"),
        "log capture not live"
    );
    assert_eq!(leak(&captured), None, "a log line leaked a key");
}

/// A makinax pass-through answer (`get_module_state`) never leaks a configured private-IP endpoint with a short path key: a configured RPC is known whole, a private IP host is known, and a tool-error result gets both redaction layers like any error.
#[test]
fn a_short_keyed_private_endpoint_never_leaves_a_pass_through_answer() {
    let settings: crate::settings::Settings = toml::from_str(
        r#"
[rpc_urls]
hyperevm = ["https://x.example.invalid/v2/K1", "http://10.77.0.5:8545/FAKEPRIVKEY"]
"#,
    )
    .unwrap();
    crate::redact::register_settings(&settings);
    // Success path: a state answer that names the configured URL.
    let state = serde_json::json!({
        "module": "0x0000000000000000000000000000000000000002",
        "source": "http://10.77.0.5:8545/FAKEPRIVKEY",
        "via": "10.77.0.5",
    })
    .to_string();
    let ok = scrub_tool_outcome(Ok(CallToolResult::success(vec![Content::text(state)]))).unwrap();
    let text = tool_text_any(&ok);
    assert!(
        !text.contains("FAKEPRIVKEY") && !text.contains("10.77.0.5"),
        "{text}"
    );
    // Error path, returned as a result (`isError`), with an unregistered
    // endpoint in it too.
    let err = CallToolResult::error(vec![Content::text(
        "rpc: block number: error sending request for url (http://10.77.0.5:8545/FAKEPRIVKEY); also http://10.99.0.1:8545/OtherKey",
    )]);
    let out = scrub_tool_outcome(Ok(err)).unwrap();
    let text = tool_text_any(&out);
    for leaked in ["FAKEPRIVKEY", "10.77.0.5", "OtherKey", "10.99.0.1"] {
        assert!(!text.contains(leaked), "{text}");
    }
}

/// `self_update` is not run by the every-tool test (it installs into the user's home), so its answers are checked here through the same exit: an update error carrying a keyed URL reaches the agent without it, and success and failure answers pass unchanged.
#[cfg(unix)]
#[test]
fn self_update_answers_pass_the_exit_without_a_key() {
    use std::os::unix::process::ExitStatusExt;
    let err = std::io::Error::other(
        "download failed: error sending request for url (https://upd.example.org/v2/UpdKey0123456789xyz)",
    );
    let out = scrub_tool_outcome(super::self_update_answer(Err(err))).unwrap_err();
    assert!(
        !out.message.contains("UpdKey0123456789xyz"),
        "{}",
        out.message
    );
    assert!(out.message.starts_with("self-update:"), "{}", out.message);
    let ok = scrub_tool_outcome(super::self_update_answer(Ok(
        std::process::ExitStatus::from_raw(0),
    )))
    .unwrap();
    assert!(tool_text_any(&ok).contains("binaries swapped"));
    // A finished update says what looks like a bug after an upgrade but isn't, and that the guide holds the same list.
    let body: serde_json::Value = serde_json::from_str(&tool_text_any(&ok)).unwrap();
    assert_eq!(
        body["expected_after_update"].as_array().unwrap().len(),
        crate::update_policy::EXPECTED_AFTER_UPDATE.len()
    );
    assert!(
        body["expected_after_update_rule"]
            .as_str()
            .unwrap()
            .contains("one line")
    );
    let guide = include_str!("../../skills/orbit-upgrade/SKILL.md");
    assert!(guide.contains("## Expected after an upgrade, not a bug"));
    for line in crate::update_policy::EXPECTED_AFTER_UPDATE {
        let line = line
            .replace("health_check", "`health_check`")
            .replace("verify_setup", "`verify_setup`");
        assert!(
            guide.contains(&line),
            "the guide and the answer say the same: {line}"
        );
    }
    let failed = scrub_tool_outcome(super::self_update_answer(Ok(
        std::process::ExitStatus::from_raw(1 << 8),
    )))
    .unwrap_err();
    assert!(
        failed.message.contains("previous binary is intact"),
        "{}",
        failed.message
    );
}

/// Base PublicNode serves receipts, so a Safe on PublicNode alone is not told its connection "no longer confirms transactions", and nothing in health_check points it back at the busy official endpoint.
/// What such a list lacks (older logs) stays the measured past-activity row. Hermetic: guarded at the source rather than by asking PublicNode.
#[cfg(feature = "write")]
#[test]
fn a_publicnode_only_base_list_gets_no_stale_connection_warning() {
    const SETUP: &str = include_str!("setup_tools.rs");
    const KIT_CHAIN_SOURCE: &str = include_str!("../kit_chain.rs");
    for gone in [
        "confirms transactions",
        "retired_public_rpc_report",
        "a confirmation that never comes",
    ] {
        assert!(!SETUP.contains(gone), "{gone}");
    }
    for gone in [
        "fn public_rpc_list_is_retired",
        "fn public_rpc_retired_alone",
    ] {
        assert!(!KIT_CHAIN_SOURCE.contains(gone), "{gone}");
    }
    // The health_check blocking list is fed by the measured checks only.
    let body = &SETUP[SETUP.find("let fork_backend = {").unwrap()..];
    let body = &body[..body.find("Some(rows)").unwrap()];
    assert!(!body.contains("public_rpc"), "{body}");
}

/// The submit wire's answer on a retry. Lives here, not beside the boundary test in write_tools: this test arranges an active mandate directly, which the write_tools source scan forbids any tool from doing.
#[cfg(feature = "write")]
mod mandate_retry_answer {
    use crate::tools::write_tools::{
        PresentMandateForSigningArgs, ProposeGlobalMandateArgs, SubmitMandateSignatureArgs,
    };
    use rmcp::handler::server::wrapper::Parameters;
    use rmcp::model::CallToolResult;

    fn body_of(res: &CallToolResult) -> serde_json::Value {
        let raw = res
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default();
        serde_json::from_str(&raw).expect("tool returns JSON text")
    }

    /// Retrying a consumed presentation whose mandate is active says it is already active; a consumed one whose mandate is not active still refuses as consumed.
    #[tokio::test]
    async fn a_consumed_retry_of_an_active_mandate_says_already_active() {
        let dir = tempfile::tempdir().unwrap();
        let svc = super::offline_service(dir.path()).await;
        svc.propose_global_core(ProposeGlobalMandateArgs {
            based_on_proposal: None,
            carry_over: None,
            expected_base: None,
            answers: Default::default(),
            profile: Some(crate::policy::profile::Profile {
                intent: crate::policy::profile::Intent::Yield,
                assets: vec!["USDC".into()],
                intended_deposit: "10000".into(),
                risk: crate::policy::profile::RiskTier::Cautious,
                allow_debt: Some(false),
                no_review: false,
            }),
            accept_scope_contradiction: None,
            overrides: Default::default(),
        })
        .await
        .expect("proposes");
        let shown = body_of(
            &svc.present_mandate_for_signing(Parameters(PresentMandateForSigningArgs {
                decline: None,
                proposal_id: None,
            }))
            .await
            .expect("presents"),
        );
        let id = shown["presentation_id"].as_str().unwrap().to_string();
        let proposal_id = shown["proposal_id"].as_str().unwrap().to_string();
        svc.presentations().consume(&id).unwrap();
        let submit = || {
            svc.submit_mandate_signature(Parameters(SubmitMandateSignatureArgs {
                presentation_id: id.clone(),
                signature: "0x00".into(),
                signer_address: None,
            }))
        };
        let e = submit()
            .await
            .expect_err("not active yet: consumed refuses");
        assert!(e.message.contains("already consumed"), "{}", e.message);

        let ctx = svc.pipeline();
        let p = ctx
            .indexer
            .lock()
            .unwrap()
            .get_proposal(&proposal_id)
            .unwrap()
            .unwrap();
        let doc = crate::policy::global::parse_global(&p.mandate_toml).unwrap();
        ctx.mandates.activate_global(&doc).unwrap();
        ctx.indexer
            .lock()
            .unwrap()
            .set_proposal_status(&proposal_id, "activated")
            .unwrap();
        let v = body_of(
            &submit()
                .await
                .expect("an active mandate answers, not refuses"),
        );
        assert_eq!(v["activated"], true);
        assert_eq!(v["already_active"], true);
        assert_eq!(v["mandate_version"], doc.mandate.version);
        assert_eq!(v["safes"], serde_json::json!(doc.mandate.safes));

        // A newer mandate replaces it: the same retry never says "active".
        let mut newer = doc.clone();
        newer.mandate.version += 1;
        ctx.mandates.activate_global(&newer).unwrap();
        let v = body_of(
            &submit()
                .await
                .expect("a replaced mandate answers, not refuses"),
        );
        assert_eq!(v["activated"], false);
        assert_eq!(v["already_active"], false);
        assert_eq!(v["replaced"], true);
        assert_eq!(v["active_version"], newer.mandate.version);
    }

    /// A stale snapshot is never the currency on signing terms: the recorded snapshot says USD, the module cannot be read just now, so the terms show a neutral unit with the note, never "$".
    #[tokio::test]
    async fn a_stale_snapshot_never_puts_dollars_on_signing_terms() {
        let dir = tempfile::tempdir().unwrap();
        let svc = super::offline_service(dir.path()).await;
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: "demo".into(),
                block: 1,
                ts_unix: 1,
                nav: "100".into(),
                nav_currency: "USD".into(),
                positions_json: "[]".into(),
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
                nav_decimals: Some(18),
            })
            .unwrap();
        svc.propose_global_core(ProposeGlobalMandateArgs {
            based_on_proposal: None,
            carry_over: None,
            expected_base: None,
            answers: Default::default(),
            profile: Some(crate::policy::profile::Profile {
                intent: crate::policy::profile::Intent::Yield,
                assets: vec!["USDC".into()],
                intended_deposit: "10000".into(),
                risk: crate::policy::profile::RiskTier::Cautious,
                allow_debt: Some(false),
                no_review: false,
            }),
            accept_scope_contradiction: None,
            overrides: Default::default(),
        })
        .await
        .expect("proposes");
        let shown = body_of(
            &svc.present_mandate_for_signing(Parameters(PresentMandateForSigningArgs {
                decline: None,
                proposal_id: None,
            }))
            .await
            .expect("presents"),
        );
        let rows = shown["mandate"].as_array().expect("rows");
        let cap = rows
            .iter()
            .find(|r| r["label"] == "Most per action")
            .and_then(|r| r["value"].as_str())
            .expect("the per-action cap is shown");
        assert!(!cap.contains('$'), "{cap}");
        assert!(
            cap.contains("(amount shown when Orbit can read your wallet's currency)"),
            "{cap}"
        );
        assert!(
            rows.iter()
                .all(|r| !r["value"].as_str().unwrap_or("").contains('$'))
        );
    }
}

/// health_check's past-activity probe: one small log read from where the catch-up stands; answered is `readable`, a real refusal asked twice is `refused`, a transport error or rate limit, or a head that does not answer, is `could_not_check`.
#[tokio::test(flavor = "current_thread")]
async fn health_check_probes_one_small_historical_log_read() {
    use super::setup_tools::{PastActivity, probe_past_activity};
    use alloy::{
        primitives::{Address, U64},
        providers::{Provider, ProviderBuilder},
        rpc::types::Log,
        transports::mock::Asserter,
    };
    const ARCHIVE: &str = "Archive requests require a personal token";
    let module = Address::repeat_byte(0x12);
    let run = |head: Option<u64>, logs: Vec<Option<&'static str>>| async move {
        let mock = Asserter::new();
        match head {
            Some(h) => mock.push_success(&U64::from(h)),
            None => mock.push_failure_msg("connection refused"),
        }
        for l in logs {
            match l {
                None => mock.push_success(&Vec::<Log>::new()),
                Some(msg) => mock.push_failure_msg(msg),
            }
        }
        let p = ProviderBuilder::new()
            .connect_mocked_client(mock.clone())
            .erased();
        let out = probe_past_activity(&p, &[], module, 52_729_245).await;
        assert!(mock.read_q().is_empty(), "every scripted answer was used");
        out
    };
    assert_eq!(
        run(Some(52_772_250), vec![None]).await,
        PastActivity::Readable
    );
    assert_eq!(
        run(Some(52_772_250), vec![Some(ARCHIVE), Some(ARCHIVE)]).await,
        PastActivity::Refused
    );
    assert_eq!(
        run(Some(52_772_250), vec![Some(ARCHIVE), None]).await,
        PastActivity::Readable,
        "a refusal is asked once more before it is believed"
    );
    assert_eq!(
        run(
            Some(52_772_250),
            vec![Some("HTTP 429 request limit reached")]
        )
        .await,
        PastActivity::CouldNotCheck,
        "a rate limit says nothing about past activity"
    );
    assert_eq!(run(None, vec![]).await, PastActivity::CouldNotCheck);
    assert_eq!(PastActivity::CouldNotCheck.label(), "could_not_check");
    assert!(super::setup_tools::is_past_log_refusal(
        "error code -32602: query exceeds max block range 1000"
    ));
    assert!(!super::setup_tools::is_past_log_refusal(
        "operation timed out"
    ));
}

/// The blocking note for a connection that can't read past activity is plain, says what actually happens, names the network, echoes no endpoint, appears once per network, and offers only fixes that work there: on Base the free list too, on Ethereum (whose free connection refuses archive reads) only a private connection.
#[test]
fn health_check_names_only_fixes_that_work_on_that_network() {
    use super::setup_tools::{PastActivityGap, past_activity_report, public_list_would_fix};
    let gap = |chain: &str, public_fix| PastActivityGap {
        chain: chain.into(),
        public_fix,
    };
    let rows = past_activity_report(&[gap("base", true), gap("base", true), gap("mainnet", false)]);
    assert_eq!(rows.len(), 2, "once per network: {rows:?}");
    let base = rows.iter().find(|r| r["chain"] == "base").unwrap();
    let eth = rows.iter().find(|r| r["chain"] == "mainnet").unwrap();
    for row in [base, eth] {
        assert_eq!(row["what"], "network_connection");
        assert_eq!(row["status"], "blocking");
        let consequence = row["consequence"].as_str().unwrap();
        assert!(consequence.contains("past activity"), "{consequence}");
        assert!(consequence.contains("may be out of date"), "{consequence}");
        assert!(consequence.contains("may wait"), "{consequence}");
        assert!(!consequence.contains("refused"), "{consequence}");
        let remedy = row["remedy"].as_str().unwrap();
        assert!(remedy.contains("kind=private"), "{remedy}");
        let text = row.to_string().to_lowercase();
        for absent in ["http", "drpc", "publicnode", "rpc url", "getlogs", "eth_"] {
            assert!(!text.contains(absent), "{absent}: {text}");
        }
    }
    assert!(base["consequence"].as_str().unwrap().contains("on Base"));
    assert!(base["remedy"].as_str().unwrap().contains("kind=public"));
    let eth_remedy = eth["remedy"].as_str().unwrap();
    assert!(!eth_remedy.contains("kind=public"), "{eth_remedy}");
    assert!(
        eth_remedy.contains("private connection is needed"),
        "{eth_remedy}"
    );
    assert!(past_activity_report(&[]).is_empty());

    // The public fix is offered only where it reads past activity and is not already what is configured; with no keyless base.drpc.org, no free list reads past activity, Base included.
    let s = |v: &[&str]| v.iter().map(|u| u.to_string()).collect::<Vec<_>>();
    assert!(!public_list_would_fix(
        "base",
        &s(&[
            "https://mainnet.base.org",
            "https://base-rpc.publicnode.com"
        ])
    ));
    assert!(!public_list_would_fix(
        "base",
        &s(&crate::kit_chain::public_rpcs_for("base"))
    ));
    // A config saved with the earlier order of the same free list.
    assert!(!public_list_would_fix(
        "base",
        &s(&[
            "https://mainnet.base.org",
            "https://base-rpc.publicnode.com",
            "https://base.drpc.org"
        ])
    ));
    assert!(!public_list_would_fix(
        "mainnet",
        &s(&["https://private.example/v2"])
    ));
}

/// Signed rules with a re-trip window under 5 s still load and govern, and health_check says so plainly as an advisory, never as blocking. A new proposal with the same value is refused (see `a_proposal_with_an_unworkable_value_is_refused`).
#[cfg(feature = "write")]
#[tokio::test]
async fn signed_rules_with_an_unworkable_value_load_and_health_check_advises() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let profile = crate::policy::profile::Profile {
        intent: crate::policy::profile::Intent::Yield,
        assets: vec!["USDC".into()],
        intended_deposit: "10000".into(),
        risk: crate::policy::profile::RiskTier::Cautious,
        allow_debt: Some(false),
        no_review: false,
    };
    let mut doc =
        // Activation refuses a Safe that is not configured here; this fixture configures only `demo`.
        crate::policy::profile::derive(&profile, vec!["demo".into()], 1).unwrap();
    doc.mandate.activated_at = Some("2026-09-14T00:00:00Z".into());
    doc.global
        .circuit_breaker
        .get_or_insert_with(Default::default)
        .retrip_escalation_window_s = 0;
    svc.pipeline()
        .mandates
        .activate_global(&doc)
        .expect("signed rules still load");
    assert!(
        svc.pipeline().mandates.active_global().is_some(),
        "and govern"
    );
    let res = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
    let advisories = v["rules_advisories"].as_array().expect("advisories");
    assert!(
        advisories.iter().any(|a| a["safe"] == "demo"
            && a["note"]
                == "Your rules have a wait after the loss limit trips again of under 5 seconds; set new rules to fix it."),
        "{advisories:?}"
    );
    let blocking = v["blocking"].to_string();
    assert!(!blocking.contains("re-trip"), "never blocking: {blocking}");
}

/// A configuration-only selection that leaves Starter Kit 0.10.0 out still derives Starter Kit's bridge recipients when Starter Kit is installed: the registry scope comes from the selection and the installed packages.
#[tokio::test]
async fn configuration_only_compose_keeps_an_installed_kits_recipients() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let settings = svc.settings();
    let mut cfg = settings.machines["demo"].clone();
    // Its own module, so the remembered registry touches no other test.
    cfg.module = "0x00000000000000000000000000000000000ca5e1"
        .parse()
        .unwrap();
    let registry: alloy::primitives::Address = "0xd91567af9d2792cb5760a73a7fc526c7c634876a"
        .parse()
        .unwrap();
    crate::bridges::selection::BridgeScope::remember(&cfg.chain, cfg.module, registry);

    let raw = include_str!("../../tests/fixtures/dialectic-starter-kit-0.10.0.manifest.json");
    let installed_of = |v: &serde_json::Value| {
        let manifest = crate::packages::verify_manifest(v).unwrap();
        crate::packages::registry::InstalledPackage {
            package_id: manifest.package_id.clone(),
            version: manifest.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest,
            content_hash: None,
            signed_manifest: Some(v.to_string()),
        }
    };
    let kit = installed_of(&serde_json::from_str(raw).unwrap());
    let mut other = crate::packages::test_support::demo_manifest("dialectic/usd-yield", None);
    crate::packages::test_support::sign_manifest(
        &mut other,
        crate::packages::test_support::VECTORS_KEY,
    );
    let other = installed_of(&other);
    assert!(other.manifest.additional_registries.is_absent());

    let recipients = |reqs: &[crate::setup::requirements::Requirement]| {
        reqs.iter()
            .filter(|r| {
                matches!(
                    r,
                    crate::setup::requirements::Requirement::BridgeRecipient { .. }
                )
            })
            .count()
    };
    let reqs = svc
        .configuration_only_requirements(
            &cfg,
            &settings,
            1,
            std::slice::from_ref(&other),
            &[kit.clone(), other.clone()],
            false,
        )
        .await;
    assert!(recipients(&reqs) > 0, "Starter Kit's recipients: {reqs:?}");
    assert!(
        !reqs.iter().any(|r| matches!(
            r,
            crate::setup::requirements::Requirement::BridgeLanesUnverified { .. }
        )),
        "{reqs:?}"
    );
    // The same as a selection that includes Starter Kit.
    let with_kit = svc
        .configuration_only_requirements(
            &cfg,
            &settings,
            1,
            std::slice::from_ref(&kit),
            &[kit.clone(), other.clone()],
            false,
        )
        .await;
    assert_eq!(recipients(&reqs), recipients(&with_kit));
}
