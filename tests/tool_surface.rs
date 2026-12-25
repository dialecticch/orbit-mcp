//! MCP-level tool-surface regression test: spawn the real server binary, perform the stdio
//! handshake, and assert `tools/list` returns exactly the expected set for this build variant.
//!
//! Only a spawned-binary `tools/list` sees what the `#[tool_handler]` actually serves, as opposed
//! to the router a unit test inspects.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn expected_tools() -> Vec<&'static str> {
    let mut t = vec![
        "get_balances",
        "get_billing_status",
        "check_now",
        "configure_safe",
        "record_access_code",
        // The owner's own reply accepts Orbit's Terms (both builds, like the access code).
        "record_terms_reply",
        // A plan payment's receipt is a read (both builds).
        "get_receipt",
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
        "get_market_context",
        "get_package",
        "audit_package",
        "compose_root",
        "self_update",
        "package_health",
        "get_package_prices",
        "get_onboarding_status",
        "get_oracle_price",
        "get_portfolio",
        "get_position_value",
        "health_check",
        "recheck_network_pause",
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
        "get_add_chain_context",
        "set_aside_add_chain",
        "get_gas_top_up",
        "get_guide",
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
        // The makinaX server's reviewed allowlist (src/tools/makinax_surface.rs).
        "get_module_state",
        "get_module_events",
        "get_proof",
        "check_root",
        "list_owner_functions",
        "get_cctp_attestation",
    ];
    if cfg!(feature = "write") {
        t.extend([
            // The paid-plan checkout and the invoice request.
            "start_checkout",
            // The person's answer to the automatic-renewal offer.
            "record_renewal_choice",
            "submit_checkout",
            "checkout_link",
            "change_country",
            "request_invoice",
            "acknowledge_recovery_backup",
            "defer_recovery_backup",
            "set_safe_api_key",
            "configure_guardian",
            "add_swapper_mapping",
            "create_operator_keystore",
            // Sets aside never-used saved wallets from the owner page.
            "check_unused_wallets",
            "open_owner_wizard",
            "execute_action",
            "propose_onboarding_batch",
            "propose_reviewed_batch",
            "present_proposer_registration",
            "submit_proposer_signature",
            "run_quick_setup",
            "get_quick_setup_run",
            "fund_guardian",
            "get_swap_quote",
            "check_move",
            "propose_global_mandate",
            // The interview, read without proposing anything.
            "get_mandate_interview",
            // Signature transport, not approval: the owner's signature over the presented bytes is
            // the authorization. Neither name claims to activate or approve (see the forbidden-verb
            // scan below).
            "present_mandate_for_signing",
            "submit_mandate_signature",
            "present_batch_for_signing",
            "submit_batch_signature",
            "record_review_outcome",
            "open_tools",
            "resolve_operation",
            "cancel_unresolved_send",
            "set_execution_paused",
            // Owner-page steps from chat; each runs only on a verified Safe-owner signature.
            "owner_signed_step",
            "simulate_action",
            "select_setup_packages",
            "use_owner_export_for_setup",
            "discard_setup_batch",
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
            // One owner batch that removes Orbit's signer.
            "prepare_hyperliquid_signer_removal",
            // Sends a package step the owner's root already approved.
            "run_activation_steps",
            "get_hyperliquid_account_settings",
            "present_hyperliquid_account_action",
            "submit_hyperliquid_account_signature",
            // Orbit-signed path. The two above remain for an owner wallet to sign an account change
            // by hand.
            "apply_hyperliquid_account_change",
            "set_hyperliquid_agent_stopped",
            // Reduce-only stop-loss/take-profit, Orbit-signed.
            "protect_position",
            "cancel_protection",
            // Prepares a perp order call; sends nothing.
            "prepare_perp_order",
            "simulate_reviewed_setup",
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
            // The spending plan (its approval is an owner route).
            "get_funding_plan",
            // The same approval from chat, with the owner's reply.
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
            // The stop-loss allowance, owner setting and read.
            "set_stop_loss_slippage",
            "get_stop_loss_slippage",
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
        ]);
    }
    t.sort();
    t
}

/// Extract the JSON payload out of a tools/call response's text content.
fn tool_json(resp: &serde_json::Value) -> serde_json::Value {
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text content in {resp}"));
    serde_json::from_str(text).unwrap_or_else(|e| panic!("tool payload not JSON ({e}): {text}"))
}

#[test]
fn served_tool_registry_matches_build() {
    // Isolated config the spawned server will read via XDG_CONFIG_HOME.
    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("orbit");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let rootfile = format!(
        "{}/tests/fixtures/uniswap-x-filler-20260617.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let cfg_path = cfg_dir.join("config.toml");
    let base_config = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

# This test's RPC is a dead endpoint; keep health_check from paying an anvil
# probe spawn against it (the probe has its own lifecycle test).
[fork]
probe = "off"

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
        token = dir.path().join("owner-token").display(),
    );
    std::fs::write(&cfg_path, &base_config).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("XDG_CONFIG_HOME", dir.path())
        // Hermetic: keep the spawned server off the developer's real state dir.
        .env("HOME", dir.path())
        .env_remove("ORBIT__MCP__MODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn server binary");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();

    // Reader thread so a hung server fails the test instead of blocking it.
    let (tx, rx) = mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { return };
            // Answers only: the server announces notifications/tools/list_changed after
            // initialized, at no fixed place among the answers, and this test reads answers in order.
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                && v.get("id").is_some()
                && tx.send(v).is_err()
            {
                return;
            }
        }
    });

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"tool-surface-test","version":"0"}}}}}}"#
    )
    .unwrap();
    let init = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("initialize response");
    assert_eq!(init["id"], 1, "unexpected first response: {init}");

    // Instructions must describe this build, not a stale phase.
    let instructions = init["result"]["instructions"].as_str().unwrap_or_default();
    let expect_variant = if cfg!(feature = "write") {
        "read-write build"
    } else {
        "read-only build"
    };
    assert!(
        instructions.contains(expect_variant),
        "instructions do not identify the build: {instructions}"
    );
    assert!(
        !instructions.contains("NOT_YET_AVAILABLE"),
        "stale phase-2 instructions"
    );

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    // A finished setup lists fewer tools; open_tools brings every group back.
    #[cfg(feature = "write")]
    {
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":51,"method":"tools/list"}}"#
        )
        .unwrap();
        let short = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("short tools/list response");
        let short: Vec<String> = short["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for kept in [
            "finalize_root_update",
            "get_onboarding_status",
            "open_owner_wizard",
            "open_tools",
            "owner_signed_step",
            "portal_link",
            "portal_pairings",
            "prepare_hyperliquid_signer_removal",
            "record_review_outcome",
            "self_update",
            "set_execution_paused",
        ] {
            assert!(
                short.iter().any(|n| n == kept),
                "{kept} must always be listed"
            );
        }
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":52,"method":"tools/call","params":{{"name":"open_tools","arguments":{{"group":"all"}}}}}}"#
        )
        .unwrap();
        let opened = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("open_tools response");
        assert!(opened.get("error").is_none(), "open_tools failed: {opened}");
    }
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();

    let list = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("tools/list response");
    assert_eq!(list["id"], 2, "unexpected response: {list}");
    let mut names: Vec<String> = list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    #[cfg(feature = "write")]
    for name in ["simulate_action", "execute_action"] {
        let tool = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        let description = tool["description"].as_str().unwrap();
        assert!(
            description.contains("CCTP v2 bridgeId 3"),
            "{name}: {description}"
        );
        assert!(
            description.contains("Across and LayerZero are refused"),
            "{name}: {description}"
        );
        let lower = description.to_ascii_lowercase();
        assert!(
            lower.contains("source")
                && lower.contains("settlement")
                && (lower.contains("not confirmed") || lower.contains("never confirmed")),
            "{name}: {description}"
        );
    }

    // default_context versus explicit machine echo, at the served layer.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"list_actions","arguments":{{}}}}}}"#
    )
    .unwrap();
    let defaulted = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("list_actions (default)"),
    );
    assert_eq!(
        defaulted["safe"], "demo",
        "list_actions default: {defaulted}"
    );
    assert_eq!(defaulted["safe_source"], "default_context");

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"list_actions","arguments":{{"safe":"demo"}}}}}}"#
    )
    .unwrap();
    let explicit = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("list_actions (explicit)"),
    );
    assert_eq!(explicit["safe_source"], "explicit");

    // The config's RPC is a dead endpoint, so root_matches must be the string "unverifiable",
    // never false on an RPC error.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"health_check","arguments":{{}}}}}}"#
    )
    .unwrap();
    let health = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("health_check"),
    );
    assert_eq!(
        health["machines"][0]["root_matches"], "unverifiable",
        "RPC failure must not masquerade as a root mismatch: {health}"
    );

    // Wildcard shape: machine="*" with an unreachable RPC and no snapshot yields a per-machine
    // error entry, not a wholesale tool error. The result is `{safes, global}`; a failed safe must
    // not silently shrink the global denominator.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"get_portfolio","arguments":{{"safe":"*"}}}}}}"#
    )
    .unwrap();
    let wild = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("get_portfolio *"),
    );
    let entries = wild["safes"]
        .as_array()
        .unwrap_or_else(|| panic!("wildcard returns {{safes, global}}: {wild}"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["safe"], "demo");
    assert!(
        entries[0]["error"].is_string(),
        "expected per-machine error entry: {wild}"
    );
    // The only safe failed to read, so a global NAV would be a sum over an empty set; reporting
    // "0.00" there would be false.
    assert_eq!(
        wild["global"]["nav"]["amount"], "unverifiable",
        "a global sum over an incomplete set must refuse: {wild}"
    );
    assert_eq!(
        wild["global"]["enforced"], false,
        "stage 1 is disclosure; nothing binds on exposure yet: {wild}"
    );
    assert!(
        wild["global"]["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|x| x.as_str().unwrap_or("").contains("demo"))),
        "the unreadable safe must be NAMED, not just counted: {wild}"
    );

    // get_confirmation exists in both builds and refuses unknown ids with a typed error, not a
    // panic or blank.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{{"name":"get_confirmation","arguments":{{"pending_id":"pc_nonexistent"}}}}}}"#
    )
    .unwrap();
    let conf = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("get_confirmation response");
    let conf_text = conf["error"]["message"]
        .as_str()
        .or_else(|| conf["result"]["content"][0]["text"].as_str())
        .unwrap_or_default();
    assert!(
        conf_text.contains("unknown pending id"),
        "unknown pending id must be a typed refusal: {conf}"
    );

    // Hot-reload at the served layer: an unchanged config reports "unchanged"; an edited config
    // (new swapper mapping) reports "reloaded" and the machines section as changed, no restart.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{{"name":"refresh_state","arguments":{{}}}}}}"#
    )
    .unwrap();
    let unchanged = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("refresh_state (unchanged)"),
    );
    assert_eq!(unchanged["config"], "unchanged", "{unchanged}");

    std::fs::write(
        &cfg_path,
        format!("{base_config}\n[safes.demo.swappers]\nkyber = 0\n"),
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{{"name":"refresh_state","arguments":{{}}}}}}"#
    )
    .unwrap();
    let reloaded = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("refresh_state (reloaded)"),
    );
    // The server's own config watcher may have applied the edit first, in which case refresh_state
    // finds nothing left to change. Either path is correct; the change must be in effect, checked
    // below through the swapper mapping this report reads from the loaded settings.
    match reloaded["config"].as_str() {
        Some("reloaded") => assert!(
            reloaded["changed"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "safes"),
            "safes section must be reported changed: {reloaded}"
        ),
        Some("unchanged") => {}
        _ => panic!("the edited config must be in effect: {reloaded}"),
    }
    // The effect: the new mapping is loaded (the report lists every loaded
    // Safe's swappers on either path). The on-chain verification is
    // best-effort: the dead RPC yields an 'unverifiable' note, never a refusal.
    assert_eq!(
        reloaded["safes"]["demo"]["swappers"]["kyber"]["swapper_id"], 0,
        "{reloaded}"
    );

    // History responses expose the event-sync watermark (null here, as nothing synced against the
    // dead RPC, but the key must exist).
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{{"name":"get_history","arguments":{{"view":"events"}}}}}}"#
    )
    .unwrap();
    let hist = tool_json(
        &rx.recv_timeout(Duration::from_secs(30))
            .expect("get_history"),
    );
    assert!(
        hist.as_object()
            .unwrap()
            .contains_key("synced_through_block"),
        "history must carry the sync watermark: {hist}"
    );

    // Unknown-action refusals name the rootfile and point at list_actions, with structured fields.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{{"name":"preview_action","arguments":{{"action":"aavev9.moon.USDC","params":{{}}}}}}}}"#
    )
    .unwrap();
    let unk = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("preview_action response");
    let unk_text = unk["error"]["message"]
        .as_str()
        .or_else(|| unk["result"]["content"][0]["text"].as_str())
        .unwrap_or_default();
    assert!(
        unk_text.contains("list_actions"),
        "must point at list_actions: {unk}"
    );
    assert!(
        unk_text.contains("rootfile"),
        "must name the rootfile: {unk}"
    );

    // Outcomes carry a mandatory attestation: an empty quote/channel is a typed rejection at the
    // served layer.
    if cfg!(feature = "write") {
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"record_review_outcome","arguments":{{"pending_id":"pc_x","outcome":"approved","user_message_quote":"","channel":"","timestamp":"2026-07-09T10:00:00Z"}}}}}}"#
        )
        .unwrap();
        let resp = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("record_review_outcome response");
        let err_text = resp["error"]["message"]
            .as_str()
            .or_else(|| resp["result"]["content"][0]["text"].as_str())
            .unwrap_or_default();
        assert!(
            err_text.contains("attestation_required"),
            "missing attestation must be a typed rejection: {resp}"
        );
    }

    // Every write tool must take `safe` and refuse a stale `machine` key: a silently dropped
    // `safe:` would resolve to the default context and sign against whichever Safe is default.
    if cfg!(feature = "write") {
        let write_tools: &[(&str, &str)] = &[
            (
                "simulate_action",
                r#""call":{"kind":"raw","to":"0x0000000000000000000000000000000000000001","data":"0x"}"#,
            ),
            (
                "get_swap_quote",
                r#""input_token":"0x0000000000000000000000000000000000000001","output_token":"0x0000000000000000000000000000000000000002","input_amount":"1""#,
            ),
            (
                "execute_action",
                r#""call":{"kind":"raw","to":"0x0000000000000000000000000000000000000001","data":"0x"},"sim_receipt":"x","idempotency_key":"k""#,
            ),
        ];
        for (i, (tool, extra)) in write_tools.iter().enumerate() {
            let id = 100 + i;
            let sep = if extra.is_empty() { "" } else { "," };
            // A stale `machine` key must be a LOUD unknown-field error.
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{{"machine":"demo"{sep}{extra}}}}}}}"#
            )
            .unwrap();
            let resp = rx
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("{tool} (machine)"));
            let text = resp["error"]["message"]
                .as_str()
                .or_else(|| resp["result"]["content"][0]["text"].as_str())
                .unwrap_or_default()
                .to_string();
            assert!(
                text.contains("machine") || text.contains("unknown field"),
                "{tool} must REFUSE a stale `machine` key, never silently default: {resp}"
            );

            // `safe` must be ACCEPTED — whatever the call then does, the
            // failure must never be an arg-shape rejection.
            let id = 200 + i;
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{{"safe":"demo"{sep}{extra}}}}}}}"#
            )
            .unwrap();
            let resp = rx
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("{tool} (safe)"));
            let text = resp["error"]["message"]
                .as_str()
                .or_else(|| resp["result"]["content"][0]["text"].as_str())
                .unwrap_or_default()
                .to_string();
            assert!(
                !text.contains("unknown field"),
                "{tool} must ACCEPT `safe`: {resp}"
            );
        }
    }

    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(
        names,
        expected_tools(),
        "served tool registry does not match this build variant (write feature: {})",
        cfg!(feature = "write")
    );

    // Review outcomes are recordable via MCP (comfort rail, attestation-mandatory; see
    // record_review_outcome), but mandate activation stays off the MCP surface (Safe-owner
    // signature only).
    for name in &names {
        for verb in ["activate", "approve_mandate", "accept_mandate"] {
            assert!(!name.contains(verb), "forbidden tool surface: {name}");
        }
    }
}

/// A server whose client disconnected must exit (releasing the owner-page port), never linger.
/// Spawns the real binary, handshakes, closes stdin and requires the process gone within 15s
/// (rmcp's EOF handling exits promptly; the poll(2) watchdog is the backstop).
#[test]
fn server_exits_when_stdin_closes() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("orbit");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let rootfile = format!(
        "{}/tests/fixtures/uniswap-x-filler-20260617.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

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
            token = dir.path().join("owner-token").display(),
        ),
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
        .env("XDG_CONFIG_HOME", dir.path())
        // Hermetic: keep the spawned server off the developer's real state dir.
        .env("HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn server binary");

    let stdin = child.stdin.take().unwrap();
    // Give the server a moment to boot, then simulate the host reconnect:
    // the old server's stdin pipe closes.
    std::thread::sleep(Duration::from_secs(2));
    drop(stdin);

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait().expect("try_wait") {
            Some(_status) => break, // exited — port released
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                panic!("server still alive 15s after stdin closed (finding #23 regression)");
            }
            None => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}
