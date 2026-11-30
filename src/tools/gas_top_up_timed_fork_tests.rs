//! The Gas Top Up with a minimum interval, end to end on a Base fork: the leaf the pinned
//! transpiler compiles from the real templates, run through the real module by a real
//! operator key, against the real store and helpers.
//!
//! Opt-in: it spawns anvil and forks live Base (`ORBIT_E2E_BASE_RPC`, default the public
//! node the other Base fork tests use). Nothing is sent to the upstream.
//!
//! Env: ORBIT_E2E_MODULE  a live module on Base (required; the test skips without it)
//!
//! ```text
//! cargo test --lib gas_top_up_timed_fork -- --ignored --nocapture
//! ```
use super::*;
use crate::chain::module::{IERC20, IMakinaXModule};
use crate::instructions::{cooldown_fixture as fx, operational as shape};
use alloy::network::TransactionBuilder;
use alloy::primitives::{B256, TxKind, address};
use alloy::providers::ProviderBuilder;
use alloy::sol_types::SolCall;

/// A live module on Base (the one `tests/e2e_migration.rs` forks), named by ORBIT_E2E_MODULE;
/// its Safe is read from it. `None` (after saying so) when unset, as
/// `tests/support/e2e_accounts.rs` does for the integration tests;
/// ORBIT_E2E_REQUIRE_ACCOUNTS=1 makes that a failure.
fn live_module() -> Option<Address> {
    let Some(v) = std::env::var("ORBIT_E2E_MODULE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    else {
        let message = "skipping: set ORBIT_E2E_MODULE to the account under test to run this test \
                       (see tests/support/e2e_accounts.rs)";
        if std::env::var("ORBIT_E2E_REQUIRE_ACCOUNTS").is_ok_and(|v| v == "1") {
            panic!("ORBIT_E2E_REQUIRE_ACCOUNTS=1 and the accounts are not set; {message}");
        }
        eprintln!("{message}");
        return None;
    };
    Some(v.parse().expect("ORBIT_E2E_MODULE is an address"))
}
const WETH: Address = address!("4200000000000000000000000000000000000006");
const OPERATOR: Address = address!("00000000000000000000000000000000000b0b01");
const GUARDIAN: Address = address!("00000000000000000000000000000000000b0b02");
const OTHER: Address = address!("00000000000000000000000000000000000b0b03");
const FUNDER: Address = address!("00000000000000000000000000000000000b0b04");

alloy::sol! {
    interface Weth { function deposit() external payable; }
    #[sol(rpc)]
    interface SafeModules {
        function enableModule(address module) external;
        function isModuleEnabled(address module) external view returns (bool);
    }
}

/// Send from an impersonated account; `true` when the transaction succeeded.
async fn send(
    p: &crate::chain::RootProvider,
    from: Address,
    to: Address,
    value: U256,
    data: Vec<u8>,
) -> bool {
    let _: Value = p
        .raw_request("anvil_impersonateAccount".into(), (from,))
        .await
        .unwrap();
    let tx = alloy::rpc::types::TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_value(value)
        .with_gas_limit(3_000_000)
        .with_input(data);
    let hash: B256 = p
        .raw_request("eth_sendTransaction".into(), (tx,))
        .await
        .unwrap();
    for _ in 0..100 {
        if let Ok(Some(r)) = p.get_transaction_receipt(hash).await {
            return r.status();
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for {hash}");
}

async fn fund(p: &crate::chain::RootProvider, who: Address) {
    let _: Value = p
        .raw_request(
            "anvil_setBalance".into(),
            (who, U256::from(10u64).pow(U256::from(19u64))),
        )
        .await
        .unwrap();
}

/// The next block gets exactly this time.
async fn next_block_at(p: &crate::chain::RootProvider, unix: u64) {
    let _: Value = p
        .raw_request("evm_setNextBlockTimestamp".into(), (unix,))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns anvil forking live Base; run manually with --ignored"]
async fn gas_top_up_timed_fork_first_send_goes_the_second_waits_and_the_interval_frees_it() {
    let Some(module) = live_module() else {
        return;
    };
    #[allow(non_snake_case)]
    let LIVE_MODULE: Address = module;
    let rpc = std::env::var("ORBIT_E2E_BASE_RPC")
        .unwrap_or_else(|_| "https://base-rpc.publicnode.com".to_string());
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(rpc)
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let p = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    assert_eq!(p.get_chain_id().await.unwrap(), 8453);
    let module = IMakinaXModule::new(LIVE_MODULE, &p);
    let live_safe = module.safe().call().await.unwrap();
    assert!(
        !p.get_code_at(live_safe).await.unwrap().is_empty(),
        "fixture rot: the pinned module has no Safe"
    );
    #[allow(non_snake_case)]
    let LIVE_SAFE = live_safe;

    // What compose does: the package's two prototypes plus one custom wallet, the on-chain
    // code check, then the transpiler.
    let mut positions = fx::prototypes(8453);
    let rows = vec![
        crate::gas_top_up::GasRecipient {
            recipient: OPERATOR.to_checksum(None),
            amount: "2000000000000000".into(),
        },
        crate::gas_top_up::GasRecipient {
            recipient: GUARDIAN.to_checksum(None),
            amount: "250000000000000".into(),
        },
        crate::gas_top_up::GasRecipient {
            recipient: OTHER.to_checksum(None),
            amount: "100000000000000".into(),
        },
    ];
    crate::gas_top_up::apply_confirmed(
        &mut positions,
        "base",
        &OPERATOR.to_checksum(None),
        &GUARDIAN.to_checksum(None),
        &crate::gas_top_up::ConfirmedGasTopUp {
            safe_address: Some(LIVE_SAFE),
            chain: "base".into(),
            operator_address: OPERATOR.to_checksum(None),
            guardian_address: GUARDIAN.to_checksum(None),
            operator_amount: "2000000000000000".into(),
            guardian_amount: "250000000000000".into(),
            revision: "fork".into(),
            recipients: Some(rows),
        },
    )
    .unwrap();
    crate::gas_top_up::verify_cooldown_contracts(&p, 8453, &positions)
        .await
        .expect("the store and the three helpers carry the pinned code on Base");
    let lib = fx::compile_for(8453, positions, LIVE_SAFE, OPERATOR, GUARDIAN)
        .await
        .unwrap();
    assert_eq!(lib.iter().count(), 3);

    // The Safe signs that root, adds the operator, and holds wrapped native.
    for who in [LIVE_SAFE, OPERATOR, FUNDER] {
        fund(&p, who).await;
    }
    assert!(
        send(
            &p,
            LIVE_SAFE,
            LIVE_MODULE,
            U256::ZERO,
            IMakinaXModule::setAllowedInstrRootCall {
                newRoot: lib.root()
            }
            .abi_encode()
        )
        .await,
        "setAllowedInstrRoot"
    );
    assert!(
        send(
            &p,
            LIVE_SAFE,
            LIVE_MODULE,
            U256::ZERO,
            IMakinaXModule::addOperatorCall {
                newOperator: OPERATOR
            }
            .abi_encode()
        )
        .await,
        "addOperator"
    );
    // The pinned module may have been switched off on its Safe since; on the fork the Safe
    // switches it back on (a Safe may call itself).
    if !SafeModules::new(LIVE_SAFE, &p)
        .isModuleEnabled(LIVE_MODULE)
        .call()
        .await
        .unwrap()
    {
        assert!(
            send(
                &p,
                LIVE_SAFE,
                LIVE_SAFE,
                U256::ZERO,
                SafeModules::enableModuleCall {
                    module: LIVE_MODULE
                }
                .abi_encode()
            )
            .await,
            "enableModule"
        );
    }
    let one_eth = U256::from(10u64).pow(U256::from(18u64));
    assert!(send(&p, FUNDER, WETH, one_eth, Weth::depositCall {}.abi_encode()).await);
    assert!(
        send(
            &p,
            FUNDER,
            WETH,
            U256::ZERO,
            IERC20::transferCall {
                to: LIVE_SAFE,
                amount: one_eth
            }
            .abi_encode()
        )
        .await
    );

    // Orbit's own reads of the root: gas health's permission list and its refill rows.
    let cfg: crate::settings::MachineConfig =
        serde_json::from_value(json!({"chain":"base","safe":LIVE_SAFE,"module":LIVE_MODULE}))
            .unwrap();
    let root = format!("{:?}", lib.root());
    let permission = active_permission(Some(&lib), Some(&root), false, Some(8453));
    assert_eq!(permission["status"], "permission_available", "{permission}");
    let entries = permission["permissions"].as_array().unwrap().clone();
    assert_eq!(entries.len(), 3);
    let rows = |entries: Vec<Value>| {
        let (p, cfg) = (&p, &cfg);
        async move {
            refill_rows(
                p,
                cfg,
                "ETH",
                (Some(OPERATOR), Some(GUARDIAN)),
                &entries,
                None,
                tokio::time::Instant::now() + std::time::Duration::from_secs(20),
            )
            .await
            .1
        }
    };
    let row_for = |rows: &[Value], who: Address| -> Value {
        rows.iter()
            .find(|r| r["recipient"] == who.to_checksum(None))
            .cloned()
            .expect("a row per recipient")
    };
    let before = rows(entries.clone()).await;
    for who in [OPERATOR, GUARDIAN, OTHER] {
        let row = row_for(&before, who);
        assert_eq!(row["possible_now"], true, "{row}");
        assert_eq!(row["min_interval_seconds"], fx::INTERVAL);
        assert_eq!(row["last_top_up_at"], Value::Null);
        assert!(row.get("wait_note").is_none());
    }

    let leaf = |who: Address| {
        lib.iter()
            .find(|a| shape::decode_fixed(a).unwrap().recipient == who)
            .unwrap()
    };
    let harvest = |who: Address| {
        let spec = crate::writes::CallSpec::Harvest {
            action: leaf(who).qualified_name.clone(),
            params: Default::default(),
            swap_orders: vec![],
        };
        crate::writes::build::build_call(&cfg, &lib, &spec).unwrap()
    };
    let cooldown = |who: Address| shape::decode_fixed(leaf(who)).unwrap().cooldown.unwrap();
    let status = |who: Address| {
        let (p, c) = (&p, cooldown(who));
        async move {
            crate::gas_top_up::cooldown_status(p, LIVE_SAFE, &c)
                .await
                .unwrap()
        }
    };

    // 1. The first top-up to the guardian succeeds, pays exactly the amount and writes the
    //    block time into the Safe's own record.
    let guardian_before = p.get_balance(GUARDIAN).await.unwrap();
    let weth_before = IERC20::new(WETH, &p)
        .balanceOf(LIVE_SAFE)
        .call()
        .await
        .unwrap();
    let call = harvest(GUARDIAN);
    if let Err(e) = p
        .call(
            alloy::rpc::types::TransactionRequest::default()
                .with_from(OPERATOR)
                .with_to(call.to)
                .with_input(call.data.clone()),
        )
        .await
    {
        panic!("the first top-up would revert: {e:?}");
    }
    assert!(
        send(&p, OPERATOR, call.to, U256::ZERO, call.data.to_vec()).await,
        "the first top-up reverted"
    );
    let sent = U256::from(250_000_000_000_000u64);
    assert_eq!(
        p.get_balance(GUARDIAN).await.unwrap() - guardian_before,
        sent
    );
    assert_eq!(
        weth_before
            - IERC20::new(WETH, &p)
                .balanceOf(LIVE_SAFE)
                .call()
                .await
                .unwrap(),
        sent
    );
    let first = status(GUARDIAN).await;
    let block = p
        .get_block_by_number(alloy::eips::BlockNumberOrTag::Latest)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        first.last,
        Some(block.header.timestamp),
        "the store holds the block time"
    );
    assert_eq!(
        first.next_allowed,
        Some(block.header.timestamp + fx::INTERVAL)
    );
    assert!(first.too_early());
    let sent_at = block.header.timestamp;

    // The other wallets have their own timers: both still go, right away.
    for who in [OPERATOR, OTHER] {
        assert!(!status(who).await.too_early(), "{who}");
        let call = harvest(who);
        assert!(
            send(&p, OPERATOR, call.to, U256::ZERO, call.data.to_vec()).await,
            "an independent timer blocked {who}"
        );
    }

    // 2. An immediate second top-up to the guardian: Orbit says when the next one is
    //    possible, and the Safe refuses it on chain with nothing moved.
    let after = rows(entries.clone()).await;
    let row = row_for(&after, GUARDIAN);
    assert_eq!(row["possible_now"], false, "{row}");
    assert_eq!(row["next_top_up_unix"], sent_at + fx::INTERVAL);
    let note = row["wait_note"].as_str().unwrap().to_string();
    eprintln!("Orbit says: {note}");
    assert!(
        note.starts_with("The next gas top-up for this wallet is possible at ")
            && note.ends_with(" UTC."),
        "{note}"
    );
    assert_eq!(
        first.too_early_notice().unwrap(),
        format!("{note} Nothing was sent.")
    );
    let guardian_mid = p.get_balance(GUARDIAN).await.unwrap();
    let call = harvest(GUARDIAN);
    let dry = p
        .call(
            alloy::rpc::types::TransactionRequest::default()
                .with_from(OPERATOR)
                .with_to(call.to)
                .with_input(call.data.clone()),
        )
        .await;
    let why = format!("{:?}", dry.expect_err("the simulation must revert"));
    eprintln!("the Safe refuses: {why}");
    // The script fails at its fifth call, the revert helper's `revertIfTrue`.
    let helper = format!(
        "{:x}",
        shape::cooldown_contracts(8453).unwrap().revert_helper
    );
    assert!(why.contains(&helper), "{why}");
    assert!(
        !send(&p, OPERATOR, call.to, U256::ZERO, call.data.to_vec()).await,
        "a second top-up inside the interval went through"
    );
    assert_eq!(p.get_balance(GUARDIAN).await.unwrap(), guardian_mid);
    assert_eq!(
        status(GUARDIAN).await.last,
        Some(sent_at),
        "a refused top-up must not restart the interval"
    );

    // One second before the interval ends it is still refused.
    next_block_at(&p, sent_at + fx::INTERVAL - 1).await;
    assert!(
        !send(&p, OPERATOR, call.to, U256::ZERO, call.data.to_vec()).await,
        "one second early went through"
    );
    assert!(status(GUARDIAN).await.too_early());

    // 3. At the interval exactly it succeeds again, and the record moves to that block.
    next_block_at(&p, sent_at + fx::INTERVAL).await;
    assert!(
        send(&p, OPERATOR, call.to, U256::ZERO, call.data.to_vec()).await,
        "the top-up after the interval reverted"
    );
    assert_eq!(p.get_balance(GUARDIAN).await.unwrap() - guardian_mid, sent);
    let third = status(GUARDIAN).await;
    assert_eq!(third.last, Some(sent_at + fx::INTERVAL));
    assert!(third.too_early(), "a new interval has started");
    let row = row_for(&rows(entries).await, GUARDIAN);
    assert_eq!(row["possible_now"], false);
    assert_eq!(row["next_top_up_unix"], sent_at + 2 * fx::INTERVAL);
}
