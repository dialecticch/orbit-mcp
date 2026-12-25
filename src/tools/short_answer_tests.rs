//! Made-up answers: every problem case must reach the short answer.
use super::*;
use rmcp::model::{CallToolResult, Content};

fn position(id: &str, value: &str, state: &str, source: &str) -> Value {
    json!({
        "position_id": id,
        "label": format!("proto.account.{id}"),
        "description": format!("Proto {id}"),
        "display_label": format!("Proto {id}"),
        "value": value,
        "valuation_source": if value == "unverifiable" { "unavailable" } else { "accounting_instruction" },
        "is_debt": false,
        "group_id": "0",
        "last_accounted_block": 100,
        "exposure_raw": "0",
        "protocol": "proto",
        "package_ids": ["curator/pkg"],
        "holding_evidence": {"state": state, "source": source, "block": 100},
    })
}

fn portfolio_doc_fixture() -> Value {
    let mut positions = vec![
        position("held", "12.50", "nonzero", "accounting_exposure"),
        // A failed read of a single holding: never folded into the zeros.
        position(
            "broken",
            "unverifiable",
            "unknown",
            "accounting_read_failed",
        ),
        position("tracked", "unverifiable", "unknown", "tracked_read_failed"),
    ];
    for i in 0..30 {
        positions.push(position(
            &format!("z{i}"),
            "0.00",
            "zero",
            "accounting_receipt_balance",
        ));
    }
    for i in 0..20 {
        positions.push(position(
            &format!("u{i}"),
            "0.00",
            "unknown",
            "zero_accounting_value",
        ));
    }
    // A zero with a price problem stays listed.
    let mut priced = position("unpriced", "0.00", "zero", "receipt_token_balance");
    priced["pricing_issue"] = json!({"reason": "no_route"});
    positions.push(priced);
    json!({
        "machine": "base-safe",
        "chain": "base",
        "as_of": "2026-12-15T00:00:00Z",
        "block": 100,
        "data_age_seconds": 30,
        "nav": {"amount": "12.50", "partial": true, "known_amount": "12.50", "currency": "USD"},
        "value_note": "Part of the value could not be read.",
        "idle_balances": [{"token": "USDC", "amount": "1.0", "value": "1.0"}],
        "positions": positions,
        "guardrails": {"paused": true, "suspended": false, "operating_mode": "OPEN"},
        "policy": {
            "remaining_daily_budget": "1000.00",
            "pending_reviews": [{"pending_id": "pc_1"}],
            "governance": {"activated_by": "0xabc", "provenance": "signed by 0xabc"},
            "provenance": "signed by 0xabc",
        },
        "bridges_in_flight": [],
        "exposure_groups": [{"protocol": "proto", "net": "12.50"}],
        "warnings": ["the curator's feed refused access for package curator/pkg (HTTP 402)"],
        "execution_paused": true,
        "execution_paused_note": "paused",
    })
}

fn short_of(tool: &str, args: Value, full: &Value) -> Value {
    let r = compact_result_on_wire(tool, args, full);
    serde_json::from_str(&r).unwrap()
}

fn compact_result_on_wire(tool: &str, args: Value, full: &Value) -> String {
    let r = super::super::compact_result::on_wire(
        tool,
        args.as_object(),
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string_pretty(full).unwrap(),
        )])),
    )
    .unwrap();
    r.content[0].as_text().unwrap().text.clone()
}

#[test]
fn portfolio_folds_only_zeros_and_keeps_every_problem() {
    let full = portfolio_doc_fixture();
    let short = short_of("get_portfolio", json!({"safe": "base-safe"}), &full);
    let listed: Vec<&str> = short["positions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["position_id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec!["held", "broken", "tracked", "unpriced"]);
    // Unreadable never reads as zero: the value and the failed read stay.
    let broken = &short["positions"][1];
    assert_eq!(broken["value"], "unverifiable");
    assert_eq!(
        broken["holding_evidence"]["source"],
        "accounting_read_failed"
    );
    assert_eq!(broken["valuation_source"], "unavailable");
    assert_eq!(short["positions"][3]["pricing_issue"]["reason"], "no_route");
    let zeros = &short["zero_positions"];
    assert_eq!(zeros["confirmed_count"], 30);
    assert_eq!(zeros["valued_zero_not_confirmed_count"], 20);
    assert_eq!(zeros["confirmed_ids"][0], "z0");
    assert_eq!(zeros["valued_zero_not_confirmed_ids"][19], "u19");
    // The pause, the partial value with its known part, the refused feed.
    assert_eq!(short["guardrails"]["paused"], true);
    assert_eq!(short["execution_paused"], true);
    assert_eq!(short["nav"]["partial"], true);
    assert_eq!(short["nav"]["known_amount"], "12.50");
    assert_eq!(short["value_note"], full["value_note"]);
    assert_eq!(short["warnings"], full["warnings"]);
    assert_eq!(
        short["policy"]["pending_reviews"],
        full["policy"]["pending_reviews"]
    );
    assert_eq!(short["policy"]["remaining_daily_budget"], "1000.00");
    // Left out, and said so.
    assert!(short["policy"].get("governance").is_none());
    assert!(short.get("exposure_groups").is_none());
    assert!(short["positions"][0].get("label").is_none());
    assert_eq!(short["left_out"], PORTFOLIO_LEFT_OUT);
    assert!(short["left_out"].as_str().unwrap().contains("detail=true"));
    // detail=true: the full answer, only compacted.
    let back = short_of("get_portfolio", json!({"detail": true}), &full);
    assert_eq!(back, full);
}

#[test]
fn every_safe_of_a_fleet_answer_is_short_and_an_error_stays() {
    let mut other = portfolio_doc_fixture();
    other["machine"] = json!("mainnet-safe");
    let full = json!({
        "safes": [
            portfolio_doc_fixture(),
            other,
            {"safe": "hyper-safe", "chain": "hyperevm", "error": "the read failed"},
        ],
        "global": {"nav": {"amount": "25.00"}, "deployments": [{"protocol": "proto"}]},
    });
    let short = short_of("get_portfolio", json!({"safe": "*"}), &full);
    assert_eq!(short["safes"][1]["machine"], "mainnet-safe");
    assert_eq!(short["safes"][1]["zero_positions"]["confirmed_count"], 30);
    // Which wallet each warning is about stays with it.
    assert_eq!(short["safes"][0]["warnings"], full["safes"][0]["warnings"]);
    assert_eq!(short["safes"][2], full["safes"][2]);
    assert!(short["global"].get("deployments").is_none());
    assert_eq!(short["global"]["nav"], full["global"]["nav"]);
}

fn market_fixture() -> Value {
    let stats = json!({
        "methodology": "Trailing mean of hourly samples, long text repeated for every position.",
        "windows": {
            "24h": {"mean_bps": 400, "p50_bps": 390, "p25_bps": 380, "p75_bps": 410, "min_bps": 350, "max_bps": 450, "n_samples": 24, "as_of": "2026-12-15T00:00:00Z"},
            "7d": {"mean_bps": 420, "p50_bps": 415, "p25_bps": 400, "p75_bps": 430, "min_bps": 300, "max_bps": 500, "n_samples": 168, "as_of": "2026-12-15T00:00:00Z"},
        }
    });
    json!({
        "source": "curator data feeds",
        "safe": "base-safe",
        "configured": true,
        "package_feeds": [{
            "package_id": "curator/pkg",
            "curator_pubkey": "0xkey",
            "endpoint": "https://feed.example",
            "feed_age_seconds": 5000,
            "last_usable_data_age_s": 5000,
            "max_age_s": 900,
            "polled_by_this_process": true,
            "positions": [
                {"position_id": "1", "name": "Proto USDC", "risk_status": "normal", "risk_score": 20.0,
                 "as_of": "2026-12-15T00:00:00Z", "age_known": true,
                 "apr": {"total_bps": 410, "methodology": "spot", "methodology_url": "https://x", "net_of_fees": true},
                 "apr_stats": stats, "tvl": {"amount": "100", "currency": "USD"},
                 "capacity": {"deposit_open": true},
                 "liquidity": {"currency": "USD", "exit_capacity_24h": "50"},
                 "risk_factors": [], "self_issued": false, "self_issued_duty": null},
                {"position_id": "2", "name": "Proto WETH", "risk_status": "caution",
                 "as_of": null, "age_known": false,
                 "apr": {"total_bps": 10, "methodology": "spot", "methodology_url": null, "net_of_fees": false},
                 "capacity": {"deposit_open": false}, "self_issued": true,
                 "self_issued_duty": "self_issued: the curator rates its own product."},
                {"position_id": "3", "name": "Proto DAI", "risk_status": "caution", "missing_from_feed": true,
                 "absent_for_s": 60, "escalated_to_stale": false},
            ],
        }],
        "warnings": [
            "curator feed [curator/pkg]: stale",
            "feed [curator/pkg] REFUSED: curator serves schema_version `9`",
        ],
        "content_only_note": "content-only packages serve no feed by design",
        "content_only_packages": ["curator/kit"],
    })
}

#[test]
fn market_context_keeps_stale_and_refused_feeds_and_names_positions() {
    let full = market_fixture();
    let short = short_of("get_market_context", json!({}), &full);
    let feed = &short["package_feeds"][0];
    assert_eq!(feed["feed_age_seconds"], 5000);
    assert_eq!(feed["max_age_s"], 900);
    assert!(feed.get("endpoint").is_none() && feed.get("curator_pubkey").is_none());
    assert_eq!(short["warnings"], full["warnings"]);
    let p = &feed["positions"];
    assert_eq!(p[0]["name"], "Proto USDC");
    assert_eq!(
        p[0]["apr"],
        json!({"total_bps": 410, "methodology": "spot"})
    );
    assert_eq!(
        p[0]["apr_stats"]["windows"]["24h"],
        json!({"mean_bps": 400})
    );
    assert_eq!(
        p[0]["apr_stats"]["windows"]["7d"],
        json!({"mean_bps": 420, "min_bps": 300, "max_bps": 500})
    );
    assert!(p[0]["apr_stats"].get("methodology").is_none());
    assert_eq!(p[0]["liquidity"]["exit_capacity_24h"], "50");
    assert_eq!(p[0]["tvl"]["amount"], "100");
    assert!(p[0].get("capacity").is_none() && p[0].get("self_issued").is_none());
    // Said only when true: deposits closed, fees not included, self-issued, unknown age.
    assert_eq!(p[1]["capacity"]["deposit_open"], false);
    assert_eq!(p[1]["apr"]["net_of_fees"], false);
    assert_eq!(p[1]["self_issued"], true);
    assert_eq!(p[1]["age_known"], false);
    assert!(p[1]["self_issued_duty"].is_string());
    // Missing from the feed stays as it is.
    assert_eq!(p[2], full["package_feeds"][0]["positions"][2]);
    assert_eq!(
        short["content_only_packages"],
        full["content_only_packages"]
    );
    assert_eq!(short["left_out"], MARKET_LEFT_OUT);
    assert_eq!(
        short_of("get_market_context", json!({"detail": true}), &full),
        full
    );
}

/// The short answer says how a position is left in one sentence, without the figures behind it, and
/// nothing where there is nothing to say.
#[test]
fn market_context_keeps_how_a_position_is_left() {
    let mut full = market_fixture();
    let p = &mut full["package_feeds"][0]["positions"];
    p[0]["exit_queue"] = json!({"usual_hours": 39, "as_of": "2026-12-23T15:00:00Z"});
    p[0]["exit_mix"] = Value::Null;
    p[0]["exit_words"] = "Leaving goes through a queue.".into();
    p[0]["exit_minimum_note"] = "The minimum is checked only when you ask.".into();
    for key in ["exit_queue", "exit_mix", "exit_words", "exit_minimum_note"] {
        p[1][key] = Value::Null;
    }
    let short = short_of("get_market_context", json!({}), &full);
    let p = &short["package_feeds"][0]["positions"];
    assert_eq!(p[0]["exit_words"], "Leaving goes through a queue.");
    assert_eq!(
        p[0]["exit_minimum_note"],
        "The minimum is checked only when you ask."
    );
    assert!(p[0].get("exit_queue").is_none() && p[0].get("exit_mix").is_none());
    let said = p[1].as_object().unwrap();
    assert!(!said.keys().any(|k| k.starts_with("exit_")), "{said:?}");
    let detail = short_of("get_market_context", json!({"detail": true}), &full);
    assert_eq!(detail, full);
}

#[test]
fn list_actions_counts_accounting_and_keeps_names_and_units() {
    let full = json!({
        "safe": "base-safe",
        "library_root": "0xroot",
        "count": 3,
        "actions": [
            {"qualified_name": "proto.account.USDC", "protocol": "proto", "action": "account", "token": "USDC",
             "kind": "accounting", "position_id": "1", "params": []},
            {"qualified_name": "proto.deposit.USDC", "protocol": "proto", "action": "deposit", "token": "USDC",
             "kind": "management", "position_id": "1",
             "params": [{"name": "amount_to_deposit", "kind": "uint", "state_index": 0, "has_meta_type": false}]},
            {"qualified_name": "hl.withdraw_usdc_to_evm.USDC", "protocol": "hl", "action": "withdraw_usdc_to_evm",
             "token": "USDC", "kind": "harvest", "position_id": "2",
             "params": [{"name": "withdraw_amount_wei", "kind": "uint", "state_index": 0, "has_meta_type": false}],
             "amount_unit": "8-decimal USDC units", "claims_rewards": true},
        ],
        "amount_units": "A param that is a token amount takes BASE UNITS",
        "kind_meaning": "long fixed text",
        "not_listed_here": {"swaps": "fixed text"},
    });
    let short = short_of("list_actions", json!({}), &full);
    assert_eq!(short["accounting_actions"], 1);
    assert!(short.get("actions").is_none());
    let groups = short["actions_by_position"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(
        groups[0],
        json!({"position_id": "1", "actions": [
            {"qualified_name": "proto.deposit.USDC", "kind": "management", "params": ["amount_to_deposit"]}
        ]})
    );
    assert_eq!(groups[1]["position_id"], "2");
    assert_eq!(
        groups[1]["actions"][0]["amount_unit"],
        "8-decimal USDC units"
    );
    assert_eq!(groups[1]["actions"][0]["claims_rewards"], true);
    assert_eq!(short["amount_units"], full["amount_units"]);
    assert!(short.get("kind_meaning").is_none() && short.get("not_listed_here").is_none());
    assert_eq!(short["left_out"], ACTIONS_LEFT_OUT);
    // Asked for by kind: accounting entries are listed.
    let by_kind = short_of("list_actions", json!({"kind": "accounting"}), &full);
    let listed: usize = by_kind["actions_by_position"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["actions"].as_array().unwrap().len())
        .sum();
    assert_eq!(listed, 3);
    assert!(by_kind.get("accounting_actions").is_none());
    assert_eq!(
        short_of("list_actions", json!({"detail": true}), &full),
        full
    );
}

fn role(balance: Option<&str>, low: Option<bool>, error: Option<&str>) -> Value {
    json!({
        "address": "0x1111111111111111111111111111111111111111",
        "balance_base_units": balance,
        "floor_base_units": "4500",
        "low": low,
        "sufficient": low.map(|l| !l),
        "reserve_advisory": null,
        "threshold_basis": "long fixed text",
        "error": error,
        "action": null,
    })
}

fn health_fixture() -> Value {
    let machine = |name: &str, chain: &str, gas: Value| {
        json!({
            "name": name,
            "chain": chain,
            "gas_status": gas,
            "rpc_configured": true,
            "rpc_endpoint_count": 2,
            "past_activity": "readable",
            "dev_rpc_configured": false,
            "facts_backend": "anvil-fork",
            "fork": {"spawn_ms": 10},
            "fork_readiness": {"status": "pass", "latency_ms": 5, "cached": true},
            "library_root": "0xroot",
            "onchain_root": "0xroot",
            "root_matches": true,
            "module_enabled": true,
            "root_state": "matched",
            "root_state_note": "The rules match.",
            "interface_detection": {"mode_selector": "operatingMode"},
        })
    };
    let fine_gas = json!({
        "chain": "base", "native_unit": "ETH", "native_decimals": 18, "block": 1,
        "operator": role(Some("413545"), Some(false), None),
        "guardian": role(Some("250000"), Some(false), None),
        "active_top_up_permission": {"status": "permission_available", "permissions": [{"action": "x", "recipient": "0x1"}]},
        "active_erc20_transfer_permissions": {"status": "permission_available", "permissions": []},
        "safe_wrapped_native": [{"token": "0x4200", "balance_base_units": "1", "error": null}],
        "refill_affordability": [],
    });
    let mut broken_gas = fine_gas.clone();
    broken_gas["chain"] = json!("hyperevm");
    broken_gas["operator"] = role(None, None, Some("The balance could not be read"));
    broken_gas["guardian"] = role(Some("10"), Some(true), None);
    let mut broken = machine("hyper-safe", "hyperevm", broken_gas);
    broken["fork_readiness"] = json!({"status": "fail", "error": "anvil did not start"});
    json!({
        "version": "0.1.17+abc",
        "build": "read-write",
        "paths": {"state_dir": "/home/x/.orbit"},
        "blocking": [
            {"what": "execution_paused", "status": "paused", "consequence": "New trades wait.", "remedy": "set_execution_paused"},
            {"what": "network_paused", "chain": "base", "status": "paused", "consequence": "A value disagrees."},
        ],
        "execution_paused": true,
        "config": {"loaded_digest_matches_disk": true},
        "instance": {"role": "acting"},
        "mode": "ReadWrite",
        "compose": {"ready": true},
        "signer": {"kind": "keystore", "configured": true, "wallet_built": true, "operator_address": "0x1", "note": "ok"},
        "tenderly_configured": false,
        "tenderly_client_ready": false,
        "fork_backend": [{"chain": "base", "backend": "anvil"}],
        "reliability": {
            "operations_by_status": {"executed": 12, "pending": 1},
            "incomplete_operations": 1,
            "unclaimed_cctp_burns": [],
            "bridge_transfers": [{"op_id": "b1", "state": "sent", "safe": "base-safe"}],
            "heartbeat_stale_after_s": 300,
            "heartbeats": [
                {"service": "mcp", "age_s": 10, "status": "ok", "stale": false},
                {"service": "watchdog", "age_s": 9000, "status": "stale", "stale": true},
            ],
            "loss_check": [
                {"safe": "base-safe", "orbit_unchecked": 0, "watchdog_unchecked": 0, "note": null},
                {"safe": "hyper-safe", "orbit_unchecked": 2, "watchdog_unchecked": 0, "note": "2 actions not checked."},
            ],
            "hyperliquid_watch": [{"safe": "hyper-safe", "error": "The Hyperliquid account could not be read"}],
            "network_check_unconfirmed": [],
        },
        "machines": [machine("base-safe", "base", fine_gas), broken],
        "rpc_usage": {"mode": "normal"},
        "feeds": [
            {"safe": "base-safe", "package_id": "curator/pkg", "status": "fresh", "age_s": 30},
            {"safe": "hyper-safe", "package_id": "curator/perps", "status": "stale", "age_s": 9000},
        ],
        "renewal": {"safes": [{"safe": "base-safe", "decision": "due", "status": "blocked", "reason": "Not enough USDC."}],
                    "owner_notice": "The renewal is due and can't be paid."},
    })
}

#[test]
fn health_keeps_what_needs_attention_and_lists_problems() {
    let full = health_fixture();
    let short = short_of("health_check", json!({}), &full);
    // A blocking item and the pause.
    assert_eq!(short["blocking"], full["blocking"]);
    assert_eq!(short["execution_paused"], true);
    // A renewal that is due.
    assert_eq!(short["renewal"], full["renewal"]);
    // A stale feed, with its Safe; the fresh one is left out.
    assert_eq!(short["feeds_not_fresh"].as_array().unwrap().len(), 1);
    assert_eq!(short["feeds_not_fresh"][0]["safe"], "hyper-safe");
    // Per wallet: gas balance, floor, low, and an unreadable balance stays unreadable.
    let hyper = &short["machines"][1];
    assert_eq!(hyper["name"], "hyper-safe");
    assert_eq!(hyper["gas"]["guardian"]["low"], true);
    assert_eq!(hyper["gas"]["guardian"]["floor_base_units"], "4500");
    assert!(hyper["gas"]["operator"]["balance_base_units"].is_null());
    assert_eq!(
        hyper["gas"]["operator"]["error"],
        "The balance could not be read"
    );
    assert!(hyper["gas"]["operator"].get("address").is_none());
    assert_eq!(short["machines"][0]["root_state"], "matched");
    assert_eq!(short["machines"][0]["module_enabled"], true);
    // Unfinished work and transfers.
    let r = &short["reliability"];
    assert_eq!(r["incomplete_operations"], 1);
    assert_eq!(
        r["bridge_transfers"],
        full["reliability"]["bridge_transfers"]
    );
    assert_eq!(r["heartbeats"].as_array().unwrap().len(), 1);
    assert_eq!(r["loss_check"].as_array().unwrap().len(), 1);
    // Problems in the parts left out, each with where it is.
    let problems = short["problems"].as_array().unwrap();
    let wheres: Vec<&str> = problems
        .iter()
        .map(|p| p["where"].as_str().unwrap())
        .collect();
    assert!(
        wheres.contains(&"machines[hyper-safe].fork_readiness"),
        "{wheres:?}"
    );
    assert!(
        wheres.contains(&"reliability.hyperliquid_watch[hyper-safe]"),
        "{wheres:?}"
    );
    // Nothing fine is reported as a problem.
    assert!(
        !wheres.iter().any(|w| w.contains("base-safe")),
        "{wheres:?}"
    );
    for gone in [
        "paths",
        "compose",
        "signer",
        "fork_backend",
        "rpc_usage",
        "instance",
    ] {
        assert!(short.get(gone).is_none(), "{gone}");
    }
    assert_eq!(short["left_out"], HEALTH_LEFT_OUT);
    assert_eq!(
        short_of("health_check", json!({"detail": true}), &full),
        full
    );
}

#[test]
fn a_signer_not_configured_is_a_problem_in_the_short_health() {
    let mut full = health_fixture();
    full["signer"]["configured"] = json!(false);
    full["signer"]["note"] = json!("No signer is configured.");
    let short = short_of("health_check", json!({}), &full);
    let p = short["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["where"] == "signer")
        .cloned()
        .unwrap();
    assert_eq!(p["configured"], false);
    assert_eq!(p["note"], "No signer is configured.");
}

#[test]
fn a_refusal_or_another_answer_shape_is_never_shortened() {
    // An error result passes unchanged.
    let err = super::super::compact_result::on_wire(
        "get_portfolio",
        None,
        Ok(CallToolResult::error(vec![Content::text(
            portfolio_doc_fixture().to_string(),
        )])),
    )
    .unwrap();
    let v: Value = serde_json::from_str(&err.content[0].as_text().unwrap().text).unwrap();
    assert!(v.get("left_out").is_none());
    // Not the expected object: kept.
    assert!(shorten("health_check", None, &json!({"ok": true})).is_none());
    assert!(shorten("get_market_context", None, &json!({"configured": false})).is_none());
    assert!(shorten("get_history", None, &portfolio_doc_fixture()).is_none());
}

/// The short package answer keeps every finding and what couldn't be checked; notes and optional
/// checks are counted. An issue code nobody knows is a finding.
#[test]
fn a_short_package_answer_keeps_every_finding() {
    let issue = |severity: &str, code: &str| json!({"severity": severity, "code": code});
    let full = json!({"note": "n", "packages": [{
        "package_id": "p", "healthy": false, "diagnostics": {"feed_state": "partial"},
        "report": {"summary": "s", "layers": {"l3_feed": {
            "issues": [
                issue("hard", "a"), issue("warn", "served_undeclared"),
                issue("info", "coverage_missing"), issue("info", "new_code"),
                issue("info", "served_undeclared"),
            ],
            "unverified": ["could not read x"],
            "not_run": ["deep check", "deep check 2"],
            "not_checked_here": ["x"],
            "no_identity_check": ["position 1"],
            "a_new_list": ["y"],
        }}},
    }]});
    let short = shorten("package_health", None, &full).unwrap();
    let layer = &short["packages"][0]["report"]["layers"]["l3_feed"];
    let codes: Vec<_> = layer["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        ["a", "served_undeclared", "coverage_missing", "new_code"]
    );
    assert_eq!(layer["notes_left_out"], json!(["served_undeclared"]));
    // Only the named lists are counted; one added later stays.
    assert_eq!(layer["not_checked_here"], json!({"count": 1}));
    assert_eq!(layer["no_identity_check"], json!(["position 1"]));
    assert_eq!(layer["a_new_list"], json!(["y"]));
    assert_eq!(layer["unverified"], json!(["could not read x"]));
    assert_eq!(layer["not_run"], json!({"count": 2}));
    assert_eq!(
        short["packages"][0]["diagnostics"],
        full["packages"][0]["diagnostics"]
    );
    assert!(short["left_out"].as_str().unwrap().contains("detail=true"));
}
