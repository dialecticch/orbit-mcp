//! Controlled transport, actual compiled package instruction and captured-event ABI.
//! This is enforcement integration evidence, not an actual Core order execution.
use super::*;
use alloy::primitives::B256;
use alloy::sol_types::SolCall;
use alloy::sol_types::SolValue;
use axum::{Json, Router, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

/// The pinned facts every quote source is checked against: HyperEVM USDC's Core margin token info,
/// code and decimals.
fn quote_facts(to: &str, data: &[u8]) -> Option<Vec<u8>> {
    if to.ends_with("080c") {
        return Some(
            CoreTokenInfo {
                name: "USDC".into(),
                spots: vec![],
                deployerTradingFeeShare: 0,
                deployer: Address::ZERO,
                evmContract: Address::repeat_byte(0x6b),
                szDecimals: 2,
                weiDecimals: 8,
                evmExtraWeiDecimals: -2,
            }
            .abi_encode(),
        );
    }
    (data.get(..4) == Some(&IERC20::decimalsCall::SELECTOR[..]))
        .then(|| U256::from(6u8).abi_encode())
}

#[tokio::test]
async fn rooted_harvest_gets_fresh_risk_and_rejects_unverified_sources() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let root = lib.root();
    let action = lib
        .iter()
        .find(|a| a.action == "place_limit_order" && a.instruction.position_id == U256::from(1101))
        .unwrap()
        .qualified_name
        .clone();
    let mode = Arc::new(AtomicU8::new(0));
    // One block, one timestamp (see below).
    let block_time = chrono::Utc::now().timestamp() as u64;
    let app=Router::new().route("/rpc",post({let mode=mode.clone();move |Json(req):Json<Value>| {let mode=mode.clone();async move {
        let mode=mode.load(Ordering::SeqCst);
        let now=block_time;
        let result=match req["method"].as_str().unwrap() {
            "eth_chainId"=>json!("0x3e7"),
            "eth_getBlockByNumber"=>json!({"number":"0x64","hash":format!("{:#x}",B256::repeat_byte(1)),"parentHash":format!("{:#x}",B256::repeat_byte(2)),"sha3Uncles":format!("{:#x}",B256::ZERO),"miner":format!("{:#x}",Address::ZERO),"stateRoot":format!("{:#x}",B256::ZERO),"transactionsRoot":format!("{:#x}",B256::ZERO),"receiptsRoot":format!("{:#x}",B256::ZERO),"logsBloom":format!("0x{}","00".repeat(256)),"difficulty":"0x0","gasLimit":"0x1c9c380","gasUsed":"0x0","timestamp":format!("{:#x}",if mode==1 {now-120}else{now}),"extraData":"0x","mixHash":format!("{:#x}",B256::ZERO),"nonce":"0x0000000000000000","transactions":[],"uncles":[]}),
            "eth_getCode"=>json!("0x6080"),
            "eth_call"=>{
                let to=req["params"][0]["to"].as_str().unwrap();
                let input=req["params"][0].get("input").or_else(|| req["params"][0].get("data")).cloned().unwrap();
                let input:Bytes=serde_json::from_value(input).unwrap();
                let value=if let Some(v)=quote_facts(to,&input) { v }
                else if to.ends_with("080a") { PerpAssetInfo {coin:"BTC".into(),marginTableId:1,szDecimals:if mode==4 {7}else{5},maxLeverage:40,onlyIsolated:false}.abi_encode() }
                else if to.ends_with("0806") || to.ends_with("0807") {(if mode==3 {0u64}else{1_000_000u64}).abi_encode()}
                else if to.ends_with("0813") {Position {szi:100,entryNtl:100_000_000,isolatedRawUsd:20_000_000,leverage:5,isIsolated:true}.abi_encode()}
                else { (if mode==2 {B256::ZERO}else{root}).abi_encode() };
                json!(Bytes::from(value))
            }
            other=>panic!("unexpected read {other}"),
        };Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }}})).route("/info",post({let mode=mode.clone();move |Json(req):Json<Value>| {let mode=mode.clone();async move {
        assert_eq!(req["type"],"frontendOpenOrders");assert_eq!(req["dex"],"");
        match mode.load(Ordering::SeqCst) {
            5 => Json(json!({"error":"unavailable"})),
            // An open order holding this order's client id (1).
            6 => Json(json!([{"coin":"BTC","children":[], "isTrigger":false, "limitPx":"100000","sz":"0.001","cloid":"0x00000000000000000000000000000001"}])),
            // Another client id: no conflict.
            7 => Json(json!([{"coin":"BTC","children":[], "isTrigger":false, "limitPx":"100000","sz":"0.001","cloid":"0x00000000000000000000000000000002"}])),
            _ => Json(json!([{"coin":"BTC","children":[], "isTrigger":false, "limitPx":"100000","sz":"0.001"}])),
        }
    }}}));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    settings.state_dir = Some(dir.path().into());
    let cfg = settings.machines.get_mut("demo").unwrap();
    cfg.chain = "hyperevm".into();
    cfg.safe = Address::repeat_byte(1);
    cfg.module = Address::repeat_byte(2);
    let cfg = cfg.clone();
    settings.rpc_urls.clear();
    settings.rpc_urls.insert(
        "hyperevm".into(),
        crate::settings::Endpoints::from(format!("{base}/rpc").as_str()),
    );
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
    let mut libraries = BTreeMap::new();
    libraries.insert("demo".into(), lib);
    ctx.libraries = Arc::new(libraries);
    let params=serde_json::from_value(json!({"is_buy":true,"limit_px":"100000000000","sz":"100","reduce_only":false,"tif":"2","slot":"0"})).unwrap();
    let call = CallSpec::Harvest {
        action,
        params,
        swap_orders: vec![],
    };
    let built = crate::writes::build_call(&cfg, ctx.lib("demo").unwrap(), &call).unwrap();
    assert!(!built.has_real_accounting);
    assert!(built.affected_tokens.is_empty());
    let intent = CoreLimitOrder {
        asset: 0,
        isBuy: true,
        limitPx: 10_000_000_000_000,
        sz: 100_000,
        reduceOnly: false,
        tif: 2,
        cloid: 1,
    };
    let mut bytes = vec![1, 0, 0, 1];
    bytes.extend(intent.abi_encode());
    let mut sim = SimulationResult {
        core_writer: Some(crate::writes::corewriter::CoreWriterEvidence {
            dropped_ours: false,
            account: cfg.safe,
            actions: vec![Bytes::from(bytes)],
            complete: true,
        }),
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
        balance_diffs: vec![],
        error: None,
        backend_override_ignored: None,
        fork_state: Some("clean".into()),
        fork_state_note: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: crate::writes::simulate::CallEcho {
            from: format!("{:#x}", cfg.safe),
            to: format!("{:#x}", built.to),
            data: format!("{}", built.data),
            value: built.value.to_string(),
        },
        policy: None,
        timings: None,
        ready_to_execute: None,
        next: None,
    };
    let endpoint = format!("{base}/info");
    let risk = gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        risk.direction,
        Some(crate::policy::engine::Direction::Increase)
    );
    assert_eq!(risk.position_id, "1101");
    assert_eq!(risk.notional, Some(U256::from(100_000_000)));
    assert_eq!(risk.gross_after, Some(U256::from(300_000_000)));
    for variant in 1..=6 {
        mode.store(variant, Ordering::SeqCst);
        assert!(
            gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
                .await
                .is_err(),
            "unverified source variant {variant}"
        );
    }
    // The held client id is named, in its own words.
    mode.store(6, Ordering::SeqCst);
    let held = gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(held.contains(CLOID_HELD), "{held}");
    mode.store(7, Ordering::SeqCst);
    assert!(
        gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
            .await
            .is_ok(),
        "another order's client id is no conflict"
    );
    mode.store(0, Ordering::SeqCst);
    sim.backend = "eth_call".into();
    assert!(
        gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
            .await
            .is_err()
    );
    sim.backend = "fork".into();
    sim.core_writer.as_mut().unwrap().account = Address::repeat_byte(3);
    assert!(
        gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
            .await
            .is_err()
    );
    sim.core_writer.as_mut().unwrap().account = cfg.safe;
    sim.call.value = "1".into();
    assert!(
        gather_at(&ctx, "demo", &cfg, &call, &built, &sim, USDC, &endpoint)
            .await
            .is_err()
    );
    sim.call.value = built.value.to_string();
    // Root changes bind exits too; canonical cancels and reduce-only IOC closes
    // retain unknown notional rather than inventing a zero-valued trade.
    for name in ["cancel_order", "cancel_order_by_oid", "close_position"] {
        let action = ctx
            .lib("demo")
            .unwrap()
            .iter()
            .find(|a| a.action == name && a.instruction.position_id == U256::from(1101))
            .unwrap()
            .qualified_name
            .clone();
        let params = serde_json::from_value(match name {
            "cancel_order" => json!({"slot":"0"}),
            "cancel_order_by_oid" => json!({"oid":"1"}),
            _ => json!({"is_buy":false,"limit_px":"100000000000","sz":"100","slot":"0"}),
        })
        .unwrap();
        let exit_call = CallSpec::Harvest {
            action,
            params,
            swap_orders: vec![],
        };
        let exit_built =
            crate::writes::build_call(&cfg, ctx.lib("demo").unwrap(), &exit_call).unwrap();
        let mut exit_sim = sim.clone();
        exit_sim.call.data = format!("{}", exit_built.data);
        let mut payload = vec![
            1,
            0,
            0,
            if name == "cancel_order" {
                11
            } else if name == "cancel_order_by_oid" {
                10
            } else {
                1
            },
        ];
        if name == "close_position" {
            payload.extend(
                CoreLimitOrder {
                    reduceOnly: true,
                    tif: 3,
                    ..intent
                }
                .abi_encode(),
            );
        } else {
            payload.extend((0u32, U256::from(1)).abi_encode());
        }
        exit_sim.core_writer.as_mut().unwrap().actions = vec![Bytes::from(payload)];
        let risk = gather_at(
            &ctx,
            "demo",
            &cfg,
            &exit_call,
            &exit_built,
            &exit_sim,
            USDC,
            &endpoint,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(risk.notional.is_none());
        assert_eq!(
            risk.direction,
            (name == "close_position").then_some(crate::policy::engine::Direction::Decrease)
        );
        if name == "close_position" {
            let mut mixed = exit_sim.clone();
            mixed
                .balance_diffs
                .push(crate::writes::simulate::BalanceDiff {
                    token: format!("{USDC:#x}"),
                    before: Some("1".into()),
                    after: Some("0".into()),
                    delta: "-1".into(),
                });
            let mixed_risk = gather_at(
                &ctx,
                "demo",
                &cfg,
                &exit_call,
                &exit_built,
                &mixed,
                USDC,
                &endpoint,
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(
                mixed_risk.direction,
                Some(crate::policy::engine::Direction::Increase)
            );
        }
        assert_eq!(risk.position_id, "1101");
        mode.store(2, Ordering::SeqCst);
        assert!(
            gather_at(
                &ctx,
                "demo",
                &cfg,
                &exit_call,
                &exit_built,
                &exit_sim,
                USDC,
                &endpoint
            )
            .await
            .is_err()
        );
        mode.store(0, Ordering::SeqCst);
        let mut malformed = exit_sim.core_writer.as_ref().unwrap().actions[0].to_vec();
        malformed[4] = 1; // Noncanonical uint32 market encoding.
        exit_sim.core_writer.as_mut().unwrap().actions = vec![Bytes::from(malformed)];
        assert!(
            gather_at(
                &ctx,
                "demo",
                &cfg,
                &exit_call,
                &exit_built,
                &exit_sim,
                USDC,
                &endpoint
            )
            .await
            .is_err()
        );
    }
    let cash_action = ctx
        .lib("demo")
        .unwrap()
        .iter()
        .find(|a| a.action == "transfer_usdc_perp_to_spot")
        .unwrap()
        .qualified_name
        .clone();
    let cash_call = CallSpec::Harvest {
        action: cash_action,
        params: Default::default(),
        swap_orders: vec![],
    };
    sim.core_writer.as_mut().unwrap().actions = vec![Bytes::from(vec![1, 0, 0, 7])];
    assert!(
        gather_at(
            &ctx, "demo", &cfg, &cash_call, &built, &sim, USDC, &endpoint
        )
        .await
        .unwrap()
        .is_none()
    );
    sim.core_writer
        .as_mut()
        .unwrap()
        .actions
        .push(Bytes::from(vec![1, 0, 0, 1]));
    assert!(
        gather_at(
            &ctx, "demo", &cfg, &cash_call, &built, &sim, USDC, &endpoint
        )
        .await
        .is_err()
    );
    // A Core read failure after broadcast must not erase the cap-evaluated charge.
    mode.store(5, Ordering::SeqCst);
    super::super::record_spend_if_deployment(
        &ctx,
        "demo",
        &cfg,
        &call,
        &built,
        &sim,
        Some(U256::from(100_000_000)),
        "controlled-core-charge",
        false,
    )
    .await;
    let charges = ctx.indexer.lock().unwrap().spends_since("demo", 0).unwrap();
    assert_eq!(charges.len(), 1);
    assert_eq!(charges[0].notional_raw, "100000000");
    assert_eq!(charges[0].kind, "increase");
    server.abort();
}

/// A cross-margin perp increase reads the account at the pinned block and comes back with the
/// figures the value limits count; positions on another perp DEX, an unreadable DEX list and a
/// negative account value all leave it unestablished (fail closed). Reduce-only orders never carry it.
#[tokio::test]
async fn a_perp_increase_carries_the_pinned_account_or_why_it_could_not() {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(file),
    )
    .await
    .unwrap();
    let root = lib.root();
    let action = lib
        .iter()
        .find(|a| a.action == "place_limit_order" && a.instruction.position_id == U256::from(1101))
        .unwrap()
        .qualified_name
        .clone();
    // 0 = ok, 1 = another DEX holds a position, 2 = DEX list unreadable,
    // 3 = negative account value, 4 = DEX index > 0 reverts, 5 = DEX index
    // > 0 answers empty, 6 = a malformed DEX list.
    let mode = Arc::new(AtomicU8::new(0));
    // One block, one timestamp: a block read twice across a second boundary
    // must not look like a different block ("source block changed").
    let block_time = chrono::Utc::now().timestamp() as u64;
    let rpc = {
        let mode = mode.clone();
        move |Json(req): Json<Value>| {
            let mode = mode.load(Ordering::SeqCst);
            async move {
                let now = block_time;
                let result = match req["method"].as_str().unwrap() {
                    "eth_chainId" => json!("0x3e7"),
                    "eth_getBlockByNumber" => {
                        json!({"number":"0x64","hash":format!("{:#x}",B256::repeat_byte(1)),"parentHash":format!("{:#x}",B256::repeat_byte(2)),"sha3Uncles":format!("{:#x}",B256::ZERO),"miner":format!("{:#x}",Address::ZERO),"stateRoot":format!("{:#x}",B256::ZERO),"transactionsRoot":format!("{:#x}",B256::ZERO),"receiptsRoot":format!("{:#x}",B256::ZERO),"logsBloom":format!("0x{}","00".repeat(256)),"difficulty":"0x0","gasLimit":"0x1c9c380","gasUsed":"0x0","timestamp":format!("{now:#x}"),"extraData":"0x","mixHash":format!("{:#x}",B256::ZERO),"nonce":"0x0000000000000000","transactions":[],"uncles":[]})
                    }
                    "eth_getCode" => json!("0x6080"),
                    "eth_call" => {
                        let call = &req["params"][0];
                        let to = call["to"].as_str().unwrap();
                        let input = call
                            .get("input")
                            .or_else(|| call.get("data"))
                            .cloned()
                            .unwrap();
                        let input: Bytes = serde_json::from_value(input).unwrap();
                        let value = if let Some(v) = quote_facts(to, &input) {
                            v
                        } else if to.ends_with("080a") {
                            PerpAssetInfo {
                                coin: "BTC".into(),
                                marginTableId: 1,
                                szDecimals: 5,
                                maxLeverage: 40,
                                onlyIsolated: false,
                            }
                            .abi_encode()
                        } else if to.ends_with("0806") || to.ends_with("0807") {
                            1_000_000u64.abi_encode()
                        } else if to.ends_with("0813") {
                            // Mode 7: the same position on isolated margin with $60 posted
                            // to it (rawUsd = $60 - $100 entry).
                            Position {
                                szi: 100,
                                entryNtl: 100_000_000,
                                isolatedRawUsd: if mode == 7 { -40_000_000 } else { 0 },
                                leverage: 5,
                                isIsolated: mode == 7,
                            }
                            .abi_encode()
                        } else if to.ends_with("080f") {
                            let data = call.get("input").or_else(|| call.get("data")).unwrap();
                            let data: Bytes = serde_json::from_value(data.clone()).unwrap();
                            let (index, _) = <(u32, Address)>::abi_decode(&data).unwrap();
                            // AccountMarginSummary is all static fields, so
                            // it encodes exactly as this tuple does.
                            let summary = |value: i64, used: u64, ntl: u64| {
                                (value, used, ntl, 0i64).abi_encode()
                            };
                            match (index, mode) {
                                (0, 3) => summary(-1, 20_000_000, 100_000_000),
                                (0, _) => summary(1_000_000_000, 20_000_000, 100_000_000),
                                (_, 1) => summary(5_000_000, 1_000_000, 4_000_000),
                                (_, 4) => {
                                    return Json(
                                        json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":3,"message":"execution reverted"}}),
                                    );
                                }
                                (_, 5) => vec![],
                                _ => summary(0, 0, 0),
                            }
                        } else {
                            root.abi_encode()
                        };
                        json!(Bytes::from(value))
                    }
                    other => panic!("unexpected read {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }
        }
    };
    let info = {
        let mode = mode.clone();
        move |Json(req): Json<Value>| {
            let mode = mode.load(Ordering::SeqCst);
            async move {
                match req["type"].as_str().unwrap() {
                    "frontendOpenOrders" => (axum::http::StatusCode::OK, Json(json!([]))),
                    "clearinghouseState" => (
                        axum::http::StatusCode::OK,
                        Json(
                            json!({"assetPositions":[{"position":{"coin":"BTC","leverage":{"type":if mode == 7 {"isolated"} else {"cross"},"value":5}}}]}),
                        ),
                    ),
                    "perpDexs" if mode == 2 => {
                        (axum::http::StatusCode::BAD_GATEWAY, Json(json!({})))
                    }
                    "perpDexs" if mode == 6 => {
                        (axum::http::StatusCode::OK, Json(json!([{"name":"xyz"}])))
                    }
                    "perpDexs" => (
                        axum::http::StatusCode::OK,
                        Json(json!([null, {"name":"xyz"}, {"name":"flx"}])),
                    ),
                    other => panic!("unexpected info {other}"),
                }
            }
        }
    };
    let app = Router::new()
        .route("/rpc", post(rpc))
        .route("/info", post(info));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    settings.state_dir = Some(dir.path().into());
    let cfg = settings.machines.get_mut("demo").unwrap();
    cfg.chain = "hyperevm".into();
    cfg.safe = Address::repeat_byte(1);
    cfg.module = Address::repeat_byte(2);
    let cfg = cfg.clone();
    settings.rpc_urls.clear();
    settings.rpc_urls.insert(
        "hyperevm".into(),
        crate::settings::Endpoints::from(format!("{base}/rpc").as_str()),
    );
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
    let mut libraries = BTreeMap::new();
    libraries.insert("demo".into(), lib);
    ctx.libraries = Arc::new(libraries);
    let params = serde_json::from_value(json!({"is_buy":true,"limit_px":"100000000000","sz":"100","reduce_only":false,"tif":"2","slot":"0"})).unwrap();
    let call = CallSpec::Harvest {
        action,
        params,
        swap_orders: vec![],
    };
    let built = crate::writes::build_call(&cfg, ctx.lib("demo").unwrap(), &call).unwrap();
    let sim_for = |reduce_only: bool| {
        let intent = CoreLimitOrder {
            asset: 0,
            isBuy: true,
            limitPx: 10_000_000_000_000,
            sz: 100_000,
            reduceOnly: reduce_only,
            tif: 2,
            cloid: 1,
        };
        let mut bytes = vec![1, 0, 0, 1];
        bytes.extend(intent.abi_encode());
        SimulationResult {
            core_writer: Some(crate::writes::corewriter::CoreWriterEvidence {
                dropped_ours: false,
                account: cfg.safe,
                actions: vec![Bytes::from(bytes)],
                complete: true,
            }),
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
            balance_diffs: vec![],
            error: None,
            backend_override_ignored: None,
            fork_state: Some("clean".into()),
            fork_state_note: None,
            sim_backend_fallback_from: None,
            fidelity_note: None,
            call: crate::writes::simulate::CallEcho {
                from: format!("{:#x}", cfg.safe),
                to: format!("{:#x}", built.to),
                data: format!("{}", built.data),
                value: built.value.to_string(),
            },
            policy: None,
            timings: None,
            ready_to_execute: None,
            next: None,
        }
    };
    let endpoint = format!("{base}/info");
    let exposure = |reduce_only: bool| {
        let (ctx, cfg, call, built, endpoint) = (&ctx, &cfg, &call, &built, &endpoint);
        let sim = sim_for(reduce_only);
        async move {
            gather_at(ctx, "demo", cfg, call, built, &sim, USDC, endpoint)
                .await
                .unwrap()
                .unwrap()
                .exposure
        }
    };
    // $100 held + $100 ordered at 5x: $40 of position margin; the account had
    // $20 posted and the order adds $20.
    let mut ok = exposure(false).await.unwrap().unwrap();
    assert!(ok.block_timestamp > 0);
    assert_eq!(
        ok.info, endpoint,
        "the other Safes are read where this one was"
    );
    ok.block_timestamp = 0;
    ok.info = String::new();
    assert_eq!(
        ok,
        CoreExposure {
            account_value: U256::from(1_000_000_000u64),
            position_margin_after: U256::from(40_000_000u64),
            account_margin_after: U256::from(40_000_000u64),
            protocol: "hyperliquid".into(),
            block: 100,
            block_hash: None,
            dex_count: 3,
            declared_dexes: vec![(0, String::new())],
            conversion_price: U256::from(1_000_000u64),
            block_timestamp: 0,
            info: String::new(),
            spot: false,
        }
    );
    assert!(
        exposure(true).await.is_none(),
        "reduce-only never reaches a value limit"
    );
    for (m, gap) in [
        (1, Gap::OtherDex),
        (2, Gap::Unreadable),
        (3, Gap::NegativeValue),
        (4, Gap::Unreadable),
        (5, Gap::Unreadable),
        (6, Gap::Unreadable),
    ] {
        mode.store(m, Ordering::SeqCst);
        let why = exposure(false).await.unwrap().unwrap_err();
        assert_eq!(why.gap, gap, "mode {m}: {why:?}");
    }
    // #158 F1: the same order on an isolated position with $60 posted to it. Its margin is what is
    // posted plus what the order adds ($60 + $20), not the $40 its leverage implies; the account
    // margin is the summary's, unchanged.
    mode.store(7, Ordering::SeqCst);
    let isolated = exposure(false).await.unwrap().unwrap();
    assert_eq!(isolated.position_margin_after, U256::from(80_000_000u64));
    assert_eq!(isolated.account_margin_after, U256::from(40_000_000u64));

    server.abort();
}

/// Two HyperEVM Safes under one mandate. The other Safe's Hyperliquid account is COUNTED, read at
/// the order's pinned block: its value joins the total and its posted margin joins the protocol
/// numerator. Leverage stays per account. Anything that cannot be established about the other Safe
/// (settling, unread, isolated, another perp market, negative) refuses in that cause's own words. A
/// reduction never reads it.
#[tokio::test]
async fn another_governed_hyperevm_safe_is_counted_toward_concentration() {
    let acting = Address::repeat_byte(1);
    let other = Address::repeat_byte(9);
    // The other Safe: 0 = $300 account, $290 posted margin, 10x leverage;
    // 1 = the same account with nothing posted; 2 = its reads revert;
    // 3 = isolated margin; 4 = holds a position on another perp DEX;
    // 5 = negative account value; 6 = its position list is unavailable;
    // 7 = nothing posted but a $290 resting order that could still fill;
    // 8 = nothing posted and its order list is unavailable.
    let mode = Arc::new(AtomicU8::new(0));
    let reads = Arc::new(std::sync::Mutex::new(Vec::<(u32, Address)>::new()));
    let rpc = {
        let (mode, reads) = (mode.clone(), reads.clone());
        move |Json(req): Json<Value>| {
            let mode = mode.load(Ordering::SeqCst);
            let reads = reads.clone();
            async move {
                assert_eq!(req["method"], "eth_call", "only pinned precompile reads");
                let call = &req["params"][0];
                assert!(call["to"].as_str().unwrap().ends_with("080f"));
                assert_eq!(req["params"][1], "0x64", "read at the order's pinned block");
                let data = call.get("input").or_else(|| call.get("data")).unwrap();
                let data: Bytes = serde_json::from_value(data.clone()).unwrap();
                let (index, account) = <(u32, Address)>::abi_decode(&data).unwrap();
                assert_eq!(account, other, "only the other Safe is read here");
                reads.lock().unwrap().push((index, account));
                if mode == 2 {
                    return Json(
                        json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":3,"message":"execution reverted"}}),
                    );
                }
                let usd = |v: i64| v * 1_000_000;
                let summary = match (index, mode) {
                    (0, 1 | 7 | 8) => (usd(300), 0u64, 0u64, 0i64),
                    (0, 5) => (-1, 0, 0, 0),
                    (0, _) => (usd(300), 290_000_000, 3_000_000_000, 0),
                    (_, 4) => (usd(5), 1_000_000, 4_000_000, 0),
                    _ => (0, 0, 0, 0),
                };
                Json(
                    json!({"jsonrpc":"2.0","id":req["id"],"result":Bytes::from(summary.abi_encode())}),
                )
            }
        }
    };
    let info = {
        let mode = mode.clone();
        move |Json(req): Json<Value>| {
            let mode = mode.load(Ordering::SeqCst);
            async move {
                assert_eq!(
                    req["user"].as_str().unwrap().parse::<Address>().unwrap(),
                    other
                );
                if req["type"] == "frontendOpenOrders" {
                    return match mode {
                        8 => (axum::http::StatusCode::BAD_GATEWAY, Json(json!({}))),
                        7 => (
                            axum::http::StatusCode::OK,
                            Json(json!([
                                {"coin":"ETH","side":"B","limitPx":"2900","sz":"0.1","children":[], "isTrigger":false,"triggerPx":"0.0","isPositionTpsl":false,"reduceOnly":false},
                                {"coin":"ETH","side":"A","limitPx":"9000","sz":"5","children":[], "isTrigger":true,"triggerPx":"9100","isPositionTpsl":false,"reduceOnly":true}
                            ])),
                        ),
                        _ => (axum::http::StatusCode::OK, Json(json!([]))),
                    };
                }
                assert_eq!(req["type"], "clearinghouseState");
                let kind = if mode == 3 { "isolated" } else { "cross" };
                match mode {
                    6 => (axum::http::StatusCode::BAD_GATEWAY, Json(json!({}))),
                    1 | 7 | 8 => (
                        axum::http::StatusCode::OK,
                        Json(json!({"assetPositions":[]})),
                    ),
                    _ => (
                        axum::http::StatusCode::OK,
                        Json(
                            json!({"assetPositions":[{"position":{"coin":"ETH","leverage":{"type":kind,"value":10}}}]}),
                        ),
                    ),
                }
            }
        }
    };
    let app = Router::new()
        .route("/rpc", post(rpc))
        .route("/info", post(info));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    settings.state_dir = Some(dir.path().into());
    let cfg = settings.machines.get_mut("demo").unwrap();
    cfg.chain = "hyperevm".into();
    cfg.safe = acting;
    let mut second = cfg.clone();
    second.safe = other;
    let cfg = cfg.clone();
    settings.machines.insert("second".into(), second);
    settings.rpc_urls.clear();
    settings.rpc_urls.insert(
        "hyperevm".into(),
        crate::settings::Endpoints::from(format!("{base}/rpc").as_str()),
    );
    let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
    for machine in ["demo", "second"] {
        ctx.indexer
            .lock()
            .unwrap()
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: machine.into(),
                block: 90,
                ts_unix: chrono::Utc::now().timestamp(),
                nav: "100.00".into(),
                nav_currency: "USDC".into(),
                positions_json: "[]".into(),
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
                nav_decimals: Some(6),
            })
            .unwrap();
    }
    let g1 = crate::policy::global::parse_global(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\", \"second\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_protocol_concentration_pct = 50\nmax_perp_leverage = \"5.00\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"1\"\nabove_daily = \"1\"\n",
    )
    .unwrap();
    let usdc = |v: u64| U256::from(v) * U256::from(1_000_000u64);
    let facts_with = |isolated: bool| super::super::GatheredFacts {
        accounting_measured: true,
        facts_unconfirmed: None,
        breaker_cooldown_s: None,
        core_order_direction: Some(crate::policy::engine::Direction::Increase),
        core_open_position: Some(false),
        core_close_unread: false,
        is_core_order: true,
        perp: Some(Ok(crate::policy::global_eval::PerpFacts {
            gross_after: usdc(100),
            equity: 100_000_000,
            block: 100,
            isolated,
            isolation_requested_at: 0,
            per_dex: vec![],
        })),
        notional_raw: Some(usdc(100)),
        swap_into_accounting: false,
        is_debt_position: false,
        position_id: Some("1101".into()),
        nav_raw: None,
        nav_unavailable_reason: None,
        core_exposure: Some(Ok(CoreExposure {
            account_value: usdc(100),
            position_margin_after: usdc(20),
            account_margin_after: usdc(20),
            protocol: "hyperliquid".into(),
            block: 100,
            block_hash: None,
            dex_count: 2,
            declared_dexes: vec![(0, String::new())],
            conversion_price: U256::from(1_000_000u64),
            block_timestamp: chrono::Utc::now().timestamp() as u64,
            info: format!("{base}/info"),
            spot: false,
        })),
        position_value_after_raw: Some(usdc(20)),
        ccy_decimals: 6,
        acct_ccy: USDC,
        matrix: None,
    };
    let facts = facts_with(false);
    let gate = || super::super::global_gate(&ctx, "demo", &cfg, &g1, &facts, true, true);

    // Total: $100 + $100 on chain, $100 + $300 on Hyperliquid = $600. The
    // protocol holds $20 + $290 = $310, 51.7%, over the 50% limit, because
    // the other Safe is counted. Its own 10x leverage refuses nothing here:
    // the leverage limit is per account.
    let (denial, rules, _) = gate().await;
    let denial = denial.expect("the other Safe's margin counts toward the protocol");
    assert!(denial.rule.contains("protocol"), "{denial:?}");
    assert!(
        !rules
            .iter()
            .any(|r| r.contains("core_exposure.unverifiable"))
    );
    assert!(!denial.rule.contains("perp_leverage"));
    // The same account with nothing posted: $20 of $600, allowed. The
    // other Safe's value joined the total; nothing refuses for two Safes.
    mode.store(1, Ordering::SeqCst);
    let (denial, _, _) = gate().await;
    assert!(
        denial.is_none(),
        "two Safes trading perps are counted, not refused: {denial:?}"
    );

    // A resting order on the other Safe that could still fill counts toward the protocol at full
    // notional ($20 + $290 of $600, over 50%), exactly like the acting Safe's orders on other
    // markets. Its reduce-only stop is excluded.
    mode.store(7, Ordering::SeqCst);
    let (denial, _, _) = gate().await;
    assert!(
        denial
            .expect("the other Safe's resting order counts")
            .rule
            .contains("protocol")
    );

    // #158: the other Safe holds its position on isolated margin. It is counted like a cross
    // position, not refused for its mode, and its $290 of margin still takes the protocol over
    // the 50% limit.
    mode.store(3, Ordering::SeqCst);
    let (denial, rules, _) = gate().await;
    let denial = denial.expect("an isolated position on the other Safe still counts");
    assert!(denial.rule.contains("protocol"), "{denial:?}");
    assert!(
        !rules
            .iter()
            .any(|r| r.contains("core_exposure.unverifiable"))
    );
    // The acting Safe on isolated margin too: the same refusal, by the same limit.
    let isolated_here = facts_with(true);
    let (denial, rules, _) =
        super::super::global_gate(&ctx, "demo", &cfg, &g1, &isolated_here, true, true).await;
    let denial = denial.expect("isolated on both Safes still counts");
    assert!(denial.rule.contains("protocol"), "{denial:?}");
    assert!(!rules.iter().any(|r| r.contains("unverifiable")));
    // And with nothing posted on the other Safe, the isolated acting Safe is within the limit.
    mode.store(1, Ordering::SeqCst);
    let (denial, _, _) =
        super::super::global_gate(&ctx, "demo", &cfg, &g1, &isolated_here, true, true).await;
    assert!(denial.is_none(), "isolated within the limits: {denial:?}");

    for (m, gap) in [
        (8, Gap::Unreadable),
        (2, Gap::Unreadable),
        (4, Gap::OtherDex),
        (5, Gap::NegativeValue),
        (6, Gap::Unreadable),
    ] {
        mode.store(m, Ordering::SeqCst);
        let (denial, rules, _) = gate().await;
        let denial = denial.unwrap_or_else(|| panic!("mode {m}: allowed"));
        assert_eq!(denial.rule, "global.core_exposure.unverifiable", "mode {m}");
        // The refusal names the other Safe, not "your account".
        let named = ExposureGap::new(gap, "").on_other_safe("second");
        assert_eq!(denial.explanation, named.owner_sentence(), "mode {m}");
        assert_eq!(denial.remediation, Some(named.owner_remedy()), "mode {m}");
        assert!(
            denial
                .explanation
                .contains("your other HyperEVM Safe, second"),
            "mode {m}: {}",
            denial.explanation
        );
        assert!(!denial.explanation.contains("your Hyperliquid account"));
        assert!(rules.contains(&format!("global.core_exposure.cause:{}", gap.code())));
    }

    // The same Safes under limits kept in US dollars, with Core USDC at $0.999 (18-decimal
    // dollars). The other Safe's value and margin must be converted with the order's own price,
    // else its $290 of margin would weigh nothing next to dollar figures.
    let usd18 = |cents: u64| U256::from(cents) * U256::from(10u64).pow(U256::from(16u64));
    let price = U256::from(999_000_000_000_000_000u64);
    let usd_facts = super::super::GatheredFacts {
        accounting_measured: true,
        facts_unconfirmed: None,
        breaker_cooldown_s: None,
        core_order_direction: Some(crate::policy::engine::Direction::Increase),
        core_open_position: Some(false),
        core_close_unread: false,
        is_core_order: true,
        perp: Some(Ok(crate::policy::global_eval::PerpFacts {
            gross_after: usdc(100),
            equity: 100_000_000,
            block: 100,
            isolated: false,
            isolation_requested_at: 0,
            per_dex: vec![],
        })),
        swap_into_accounting: false,
        is_debt_position: false,
        position_id: Some("1101".into()),
        nav_raw: None,
        nav_unavailable_reason: None,
        matrix: None,
        core_exposure: Some(Ok(CoreExposure {
            account_value: usd18(9_990),
            position_margin_after: usd18(1_998),
            account_margin_after: usd18(1_998),
            protocol: "hyperliquid".into(),
            block: 100,
            block_hash: None,
            dex_count: 2,
            declared_dexes: vec![(0, String::new())],
            conversion_price: price,
            block_timestamp: chrono::Utc::now().timestamp() as u64,
            info: format!("{base}/info"),
            spot: false,
        })),
        position_value_after_raw: Some(usd18(1_998)),
        notional_raw: Some(usd18(9_990)),
        ccy_decimals: 18,
        acct_ccy: Address::ZERO,
    };
    for (m, refused) in [(0, true), (1, false), (7, true)] {
        mode.store(m, Ordering::SeqCst);
        let (denial, _, _) =
            super::super::global_gate(&ctx, "demo", &cfg, &g1, &usd_facts, true, true).await;
        assert_eq!(denial.is_some(), refused, "USD, mode {m}: {denial:?}");
        if let Some(d) = denial {
            assert!(d.rule.contains("protocol"), "USD, mode {m}: {d:?}");
        }
    }
    // The converted figures themselves: $299.70 of value and, in mode 0,
    // $289.71 of margin.
    let counted = |m| {
        mode.store(m, Ordering::SeqCst);
        let ctx = &ctx;
        async move {
            let provider = ctx.providers.get("hyperevm").unwrap();
            let pinned = crate::reads::pinned_call::PinnedEndpoints {
                primary: provider,
                urls: &[],
                cooldown_dir: None,
            };
            let Some(Ok(e)) = &usd_facts.core_exposure else {
                unreachable!()
            };
            super::count_other_safes(
                &pinned,
                vec![super::OtherSafe {
                    name: "second".into(),
                    safe: other,
                    snapshot_block: Some(90),
                    rows: Ok(vec![]),
                }],
                e,
            )
            .await
            .unwrap()
        }
    };
    let b = counted(0).await;
    assert_eq!(b.account_value, usd18(29_970));
    assert_eq!(b.margin, usd18(28_971));

    // A send from the other Safe after its snapshot is still settling, so its account cannot be
    // counted yet.
    mode.store(1, Ordering::SeqCst);
    let row = crate::indexer::ExecutionRow {
        idempotency_key: "b-send".into(),
        machine: "second".into(),
        initiator: "agent".into(),
        sim_receipt_id: "s".into(),
        tx_hash: None,
        status: "success".into(),
        gas_used: None,
        block: Some(95),
        decoded_events_json: "[]".into(),
        result_json: "{}".into(),
        ts_unix: 0,
        policy_json: None,
    };
    ctx.indexer.lock().unwrap().insert_execution(&row).unwrap();
    let (denial, _, _) = gate().await;
    let denial = denial.unwrap();
    assert_eq!(
        denial.explanation,
        ExposureGap::new(Gap::Settling, "")
            .on_other_safe("second")
            .owner_sentence()
    );
    assert!(
        denial
            .explanation
            .contains("your other HyperEVM Safe, second")
    );

    // A reduction never reads the other Safe and is never refused.
    reads.lock().unwrap().clear();
    let (denial, _, _) =
        super::super::global_gate(&ctx, "demo", &cfg, &g1, &facts, false, true).await;
    assert!(denial.is_none());
    assert!(reads.lock().unwrap().is_empty());
    server.abort();
}

/// Through `global_gate` on the live path: the other governed Safe's HyperCore account is counted
/// in its own confirming scope. When a reference confirms its reads, the result is not marked; when
/// it confirms the block but does not answer the reads, the provenance says the other Safes were
/// counted unconfirmed.
#[tokio::test]
async fn the_other_safes_count_carries_its_unconfirmed_mark_out() {
    use crate::onboard::rpc_stub_tests_support as rpc;
    let acting = Address::repeat_byte(1);
    let other = Address::repeat_byte(9);
    let precompile = alloy::primitives::address!("000000000000000000000000000000000000080f");
    let usd = |v: i64| v * 1_000_000;
    // A chain at block 100 (hash 0x11..) whose precompile answers the other
    // Safe's account: $300, nothing posted, on both perp DEXes.
    let chain = |answers: bool| {
        let s = rpc::state(100, 0x11);
        {
            let mut st = s.lock().unwrap();
            st.chain_id = 999;
            if answers {
                for (index, summary) in [
                    (0u32, (usd(300), 0u64, 0u64, 0i64)),
                    (1u32, (0i64, 0u64, 0u64, 0i64)),
                ] {
                    st.calls.insert(
                        (precompile, (index, other).abi_encode()),
                        summary.abi_encode(),
                    );
                }
            }
        }
        s
    };
    let info = {
        move |Json(req): Json<Value>| async move {
            if req["type"] == "frontendOpenOrders" {
                Json(json!([]))
            } else {
                Json(json!({"assetPositions":[]}))
            }
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let info_url = format!("http://{}/info", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/info", post(info)))
            .await
            .unwrap()
    });
    let configured = rpc::serve(chain(true)).await;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    settings.state_dir = Some(dir.path().into());
    let cfg = settings.machines.get_mut("demo").unwrap();
    cfg.chain = "hyperevm".into();
    cfg.safe = acting;
    let mut second = cfg.clone();
    second.safe = other;
    let cfg = cfg.clone();
    settings.machines.insert("second".into(), second);
    settings.rpc_urls.clear();
    settings.rpc_urls.insert(
        "hyperevm".into(),
        crate::settings::Endpoints::from(configured.as_str()),
    );
    let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
    for machine in ["demo", "second"] {
        ctx.indexer
            .lock()
            .unwrap()
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: machine.into(),
                block: 90,
                ts_unix: chrono::Utc::now().timestamp(),
                nav: "100.00".into(),
                nav_currency: "USDC".into(),
                positions_json: "[]".into(),
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
                nav_decimals: Some(6),
            })
            .unwrap();
    }
    let g1 = crate::policy::global::parse_global(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\", \"second\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n\
         max_protocol_concentration_pct = 50\nmax_perp_leverage = \"5.00\"\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"1\"\nabove_daily = \"1\"\n",
    )
    .unwrap();
    let usdc = |v: u64| U256::from(v) * U256::from(1_000_000u64);
    let facts = super::super::GatheredFacts {
        accounting_measured: true,
        facts_unconfirmed: None,
        breaker_cooldown_s: None,
        core_order_direction: Some(crate::policy::engine::Direction::Increase),
        core_open_position: Some(false),
        core_close_unread: false,
        is_core_order: true,
        perp: Some(Ok(crate::policy::global_eval::PerpFacts {
            gross_after: usdc(100),
            equity: 100_000_000,
            block: 100,
            isolated: false,
            isolation_requested_at: 0,
            per_dex: vec![],
        })),
        notional_raw: Some(usdc(100)),
        swap_into_accounting: false,
        is_debt_position: false,
        position_id: Some("1101".into()),
        nav_raw: None,
        nav_unavailable_reason: None,
        core_exposure: Some(Ok(CoreExposure {
            account_value: usdc(100),
            position_margin_after: usdc(20),
            account_margin_after: usdc(20),
            protocol: "hyperliquid".into(),
            block: 100,
            block_hash: Some(B256::repeat_byte(0x11)),
            dex_count: 2,
            declared_dexes: vec![(0, String::new())],
            conversion_price: U256::from(1_000_000u64),
            block_timestamp: chrono::Utc::now().timestamp() as u64,
            info: info_url,
            spot: false,
        })),
        position_value_after_raw: Some(usdc(20)),
        ccy_decimals: 6,
        acct_ccy: USDC,
        matrix: None,
    };
    for (reference_answers, unconfirmed) in [(true, false), (false, true)] {
        crate::onboard::reference_rpc::set_test_references(vec![
            rpc::serve(chain(reference_answers)).await,
        ]);
        let (denial, _, provenance) =
            super::super::global_gate(&ctx, "demo", &cfg, &g1, &facts, true, false).await;
        assert!(denial.is_none(), "counted, not refused: {denial:?}");
        assert_eq!(
            provenance.expect("a G1 evaluation").other_safes_unconfirmed,
            unconfirmed,
            "reference answers the reads: {reference_answers}"
        );
    }
    server.abort();
}

/// An order-path precompile read (0x80a here) that every endpoint answers out of gas, on both
/// passes, refuses through `read` as `core_read.unavailable` → `check_unavailable` (retry), never
/// as "Core order risk is unverified" / `policy_evaluation_failed`. A failure that is not node-side
/// keeps the generic refusal.
#[tokio::test]
async fn an_order_read_out_of_gas_everywhere_refuses_as_check_unavailable() {
    use crate::pipeline::reference_unavailable as ru;
    let (bad, _, s1) = crate::reads::pinned_call::tests::rpc("oog", None).await;
    let (lagging, _, s2) = crate::reads::pinned_call::tests::rpc("noblock", None).await;
    let primary =
        crate::chain::provider_from_endpoints(std::slice::from_ref(&bad), "test").unwrap();
    let urls = vec![bad.clone()];
    let ep = crate::reads::pinned_call::PinnedEndpoints {
        primary: &primary,
        urls: &urls,
        cooldown_dir: None,
    };
    let err = super::read(&ep, 0x80a, 0u32.abi_encode(), 100)
        .await
        .unwrap_err();
    let Error::PolicyDenied {
        rule,
        explanation,
        remediation,
    } = &err
    else {
        panic!("not a read miss: {err:?}");
    };
    assert_eq!(rule, ru::CORE_READ_RULE);
    assert_eq!(explanation, ru::CORE_READ_SENTENCE);
    assert!(
        remediation
            .as_deref()
            .is_some_and(|r| r.contains("core_precompile_probe")),
        "{remediation:?}"
    );
    let mcp = crate::tools::write_tools::map_exec_error_payload(err);
    let data = mcp.data.unwrap();
    assert_eq!(data["code"], "check_unavailable");
    assert_eq!(data["retry"], true);

    // 0x80f on another perp DEX (the limits check's own read): the same
    // node-side failure is carried on the gap and denied as the read miss.
    let gap = super::holds_perps(&ep, Address::repeat_byte(7), 1..2, 100, Gap::OtherDex)
        .await
        .unwrap_err();
    assert_eq!(gap.gap, Gap::Unreadable);
    assert!(gap.node_side, "{gap:?}");
    let (denial, rules, _) = crate::pipeline::core_read_exposure_denial(&gap);
    let denial = denial.unwrap();
    assert_eq!(denial.rule, ru::CORE_READ_RULE);
    assert_eq!(denial.explanation, ru::CORE_READ_SENTENCE);
    assert_eq!(rules, vec![ru::CORE_READ_RULE.to_string()]);

    // Not node-side (a node without the pinned block): the generic refusals.
    let primary =
        crate::chain::provider_from_endpoints(std::slice::from_ref(&lagging), "test").unwrap();
    let urls = vec![lagging.clone()];
    let ep = crate::reads::pinned_call::PinnedEndpoints {
        primary: &primary,
        urls: &urls,
        cooldown_dir: None,
    };
    let err = super::read(&ep, 0x80a, 0u32.abi_encode(), 100)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::InvalidParams(m) if m.contains("Core precompile read failed")),
        "{err:?}"
    );
    let gap = super::holds_perps(&ep, Address::repeat_byte(7), 1..2, 100, Gap::OtherDex)
        .await
        .unwrap_err();
    assert!(!gap.node_side);
    s1.abort();
    s2.abort();
}
