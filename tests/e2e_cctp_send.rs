#![cfg(feature = "write")]
//! CCTP send acceptance: the path verified against the encoder's own output on a
//! fork.
//!
//! Orbit builds `BridgeOrder.extraData` and the module's encoder turns it into
//! `depositForBurnWithHook`; a unit test cannot check that the encoder reads the
//! bytes as intended. This drives a real burn on a fork and reads the
//! `DepositForBurn` event Circle's TokenMessengerV2 emits, asserting:
//!
//!   * `mintRecipient` == the whitelisted recipient (funds mint to the Safe)
//!   * `destinationCaller` == bytes32(0)  (the claim is permissionless)
//!   * `maxFee` == 0                      (1:1, nobody can take a fee)
//!   * `minFinalityThreshold` == 2000     (Standard)
//!
//! The event is located by topic, not by a hardcoded TokenMessengerV2 address, so
//! the emitter is an output of the test.
//!
//! Requires `anvil` on PATH and a Base RPC:
//!   ORBIT_E2E_RPC_BASE=<url> cargo test --test e2e_cctp_send --features write \
//!     -- --ignored --nocapture

use alloy::{
    network::TransactionBuilder,
    node_bindings::Anvil,
    primitives::{Address, B256, TxKind, U256},
    providers::{Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
    sol,
    sol_types::{SolCall, SolEvent},
};
use orbit_mcp::{
    bridges::{BridgeKind, cctp},
    chain::module::{IERC20, IMakinaXModule},
};

sol! {
    /// Circle CCTP **v2** `TokenMessengerV2`. Located by topic0 below, so a
    /// signature mismatch fails the test loudly (no matching log) rather than
    /// passing vacuously.
    event DepositForBurn(
        address indexed burnToken,
        uint256 amount,
        address indexed depositor,
        bytes32 mintRecipient,
        uint32 destinationDomain,
        bytes32 destinationTokenMessenger,
        bytes32 destinationCaller,
        uint256 maxFee,
        uint32 indexed minFinalityThreshold,
        bytes hookData
    );
}

/// The live Base deployment. The module is discovered from the Safe rather than
/// hardcoded (`getModulesPaginated`), because the Safe only accepts calls from
/// an enabled module (`GS104` otherwise).
const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
/// The Base module's operator is not recorded in the repository: the fork test
/// reads it from this variable and skips, saying so, when it is unset.
const OPERATOR_ENV: &str = "ORBIT_E2E_BASE_OPERATOR";
const USDC_BASE: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const BASE_CHAIN_ID: u64 = 8453;
const MAINNET_CHAIN_ID: u64 = 1;
/// 15 USDC (6dp) — the prod-burn size band, so the fork exercises the same
/// numbers the first real burn will.
const AMOUNT: u64 = 15_000_000;

async fn rpc_send(
    p: &alloy::providers::DynProvider,
    from: Address,
    to: Address,
    data: Vec<u8>,
) -> Result<B256, String> {
    let req = TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data);
    p.raw_request::<_, B256>("eth_sendTransaction".into(), (req,))
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
#[ignore = "requires anvil and a Base RPC"]
async fn cctp_send_emits_a_one_to_one_permissionless_burn() {
    let Some(operator_hex) = std::env::var(OPERATOR_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        eprintln!(
            "SKIPPED: set {OPERATOR_ENV} to the operator of the Base module on the Safe \
             {SAFE} to run this fork test"
        );
        return;
    };
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_BASE")
        .unwrap_or_else(|_| "https://mainnet.base.org".to_string());
    let anvil = Anvil::new()
        .fork(&fork_rpc)
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let p = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();

    let safe: Address = SAFE.parse().unwrap();
    let operator: Address = operator_hex.parse().unwrap();
    let modules = orbit_mcp::chain::module::ISafe::new(safe, &p)
        .getModulesPaginated(
            "0x0000000000000000000000000000000000000001"
                .parse()
                .unwrap(),
            U256::from(10u64),
        )
        .call()
        .await
        .expect("read the Safe's enabled modules");
    let module = *modules
        .array
        .first()
        .expect("the Safe must have an enabled module");
    println!("enabled module on Base: {module:?}");
    let usdc: Address = USDC_BASE.parse().unwrap();

    // ── fork setup ────────────────────────────────────────────────────────
    // State the operator sets on the real chain; setting it on the fork makes the
    // send reachable without bypassing a check.
    for who in [safe, operator] {
        p.raw_request::<_, serde_json::Value>(
            "anvil_impersonateAccount".into(),
            (format!("{who:?}"),),
        )
        .await
        .expect("impersonate");
        p.raw_request::<_, serde_json::Value>(
            "anvil_setBalance".into(),
            (format!("{who:?}"), "0xde0b6b3a7640000"),
        )
        .await
        .expect("gas");
    }

    // Loss cap for bridgeId 3: 0 on the real chain, so the fork must supply it or
    // the send refuses.
    let cap = IMakinaXModule::setMaxBridgeLossBpsCall {
        bridgeId: BridgeKind::CctpV2.id(),
        maxLossBps: U256::from(50u64),
    }
    .abi_encode();
    rpc_send(&p, safe, module, cap).await.expect("set loss cap");

    // Whitelist the destination recipient — the same Safe address on mainnet.
    let rec = IMakinaXModule::addRecipientCall {
        destinationChainId: U256::from(MAINNET_CHAIN_ID),
        recipient: safe,
    }
    .abi_encode();
    rpc_send(&p, safe, module, rec)
        .await
        .expect("whitelist recipient");

    // Authorize the operator if it is not already.
    let m = IMakinaXModule::new(module, &p);
    if !m.isOperator(operator).call().await.unwrap_or(false) {
        let add = IMakinaXModule::addOperatorCall {
            newOperator: operator,
        }
        .abi_encode();
        rpc_send(&p, safe, module, add)
            .await
            .expect("authorize operator");
    }

    // Fund the Safe with real USDC by impersonating a current holder; the anvil
    // cheat cannot write Base USDC's balance (FiatTokenV2_2 packs its blacklist
    // flag into the balance word).
    let erc20 = IERC20::new(usdc, &p);
    let before_safe = erc20.balanceOf(safe).call().await.expect("safe balance");
    if before_safe < U256::from(AMOUNT) {
        let head = p.get_block_number().await.unwrap();
        let filter = alloy::rpc::types::Filter::new()
            .address(usdc)
            .event_signature(IERC20::Transfer::SIGNATURE_HASH)
            .from_block(head.saturating_sub(400))
            .to_block(head);
        let logs = p.get_logs(&filter).await.expect("transfer logs");
        let mut holder = None;
        for log in &logs {
            let Ok(ev) = log.log_decode::<IERC20::Transfer>() else {
                continue;
            };
            let cand = ev.inner.data.to;
            if cand == safe || cand == Address::ZERO {
                continue;
            }
            if erc20
                .balanceOf(cand)
                .call()
                .await
                .is_ok_and(|b| b >= U256::from(AMOUNT))
            {
                holder = Some(cand);
                break;
            }
        }
        let holder = holder.expect("a USDC holder in the last 400 blocks");
        println!("funding the Safe from holder {holder:?}");
        p.raw_request::<_, serde_json::Value>(
            "anvil_impersonateAccount".into(),
            (format!("{holder:?}"),),
        )
        .await
        .unwrap();
        p.raw_request::<_, serde_json::Value>(
            "anvil_setBalance".into(),
            (format!("{holder:?}"), "0xde0b6b3a7640000"),
        )
        .await
        .unwrap();
        let xfer = IERC20::transferCall {
            to: safe,
            amount: U256::from(AMOUNT),
        }
        .abi_encode();
        rpc_send(&p, holder, usdc, xfer).await.expect("fund safe");
    }
    let safe_usdc = erc20.balanceOf(safe).call().await.unwrap();
    println!("Safe USDC: {safe_usdc}");
    assert!(
        safe_usdc >= U256::from(AMOUNT),
        "Safe must hold the burn amount"
    );

    // ── the send, built by Orbit ────────────────────────────────────────
    // minOutputAmount == inputAmount, which is what makes maxFee 0 and the burn
    // 1:1. `validate` is the same call `writes::build` makes.
    let fixture: orbit_mcp::packages::PackageManifest =
        serde_json::from_str(include_str!("fixtures/cctp-six-paths.unsigned.json")).unwrap();
    let route = fixture
        .bridge_configuration
        .unwrap()
        .route(BASE_CHAIN_ID, MAINNET_CHAIN_ID)
        .unwrap();
    let send = cctp::validate_route(
        &route,
        usdc,
        route.destination.usdc,
        U256::from(AMOUNT),
        U256::from(AMOUNT),
        cctp::CctpFinality::Standard,
    )
    .expect("1:1 Standard validates");
    assert!(send.self_claim && send.max_fee.is_zero());

    let order = IMakinaXModule::BridgeOrder {
        bridgeId: BridgeKind::CctpV2.id(),
        destinationChainId: U256::from(MAINNET_CHAIN_ID),
        recipient: safe,
        inputToken: usdc,
        inputAmount: U256::from(AMOUNT),
        minOutputAmount: U256::from(AMOUNT),
        extraData: cctp::encode_extra_data(cctp::CctpFinality::Standard),
    };
    println!("extraData: 0x{}", alloy::hex::encode(&order.extraData));
    let data = IMakinaXModule::sendOutBridgeTransferCall { order }.abi_encode();
    let replay_data = data.clone();
    let tx = rpc_send(&p, operator, module, data)
        .await
        .expect("sendOutBridgeTransfer accepted");
    let receipt = p
        .get_transaction_receipt(tx)
        .await
        .expect("receipt query")
        .expect("receipt present");
    println!(
        "tx {tx:?} status={} logs={}",
        receipt.status(),
        receipt.inner.logs().len()
    );
    if !receipt.status() {
        // Replay as eth_call to recover the revert reason, decoded through Orbit's
        // own taxonomy.
        let req = TransactionRequest::default()
            .with_from(operator)
            .with_kind(TxKind::Call(module))
            .with_input(replay_data.clone());
        let why = match p.call(req).await {
            Err(e) => match e.as_error_resp().and_then(|r| r.as_revert_data()) {
                Some(b) => {
                    let d = orbit_mcp::chain::taxonomy::decode_revert(&b);
                    format!(
                        "[{}] {} (selector {}, raw {})",
                        d.code, d.explanation, d.selector, d.raw
                    )
                }
                None => format!("no revert data recoverable: {e}"),
            },
            Ok(_) => "succeeds as eth_call but reverted when mined".to_string(),
        };
        panic!("the burn reverted on the fork: {why}");
    }

    // ── the acceptance: read what the encoder actually emitted ────────────
    let topic = DepositForBurn::SIGNATURE_HASH;
    let burn = receipt
        .inner
        .logs()
        .iter()
        .find(|l| l.topic0() == Some(&topic))
        .expect(
            "no DepositForBurn log — either the burn took a different path or the v2 event \
             signature here is wrong. Either way this is a FAILURE, not something to shrug at: \
             the whole point is to read the encoder's own output rather than trust our encoding",
        );
    let ev = burn
        .log_decode::<DepositForBurn>()
        .expect("decode DepositForBurn")
        .inner
        .data;

    println!("\n───── DepositForBurn, as emitted ─────");
    println!("  emitter (TokenMessengerV2) : {:?}", burn.address());
    println!("  burnToken                  : {:?}", ev.burnToken);
    println!("  amount                     : {}", ev.amount);
    println!("  depositor                  : {:?}", ev.depositor);
    println!("  mintRecipient              : {:?}", ev.mintRecipient);
    println!("  destinationDomain          : {}", ev.destinationDomain);
    println!("  destinationCaller          : {:?}", ev.destinationCaller);
    println!("  maxFee                     : {}", ev.maxFee);
    println!("  minFinalityThreshold       : {}", ev.minFinalityThreshold);
    println!(
        "  hookData                   : 0x{}",
        alloy::hex::encode(&ev.hookData)
    );

    // 1. mintRecipient is the whitelisted recipient, left-padded to bytes32.
    let expect_recipient = B256::left_padding_from(safe.as_slice());
    assert_eq!(
        ev.mintRecipient, expect_recipient,
        "mintRecipient must be the whitelisted recipient — funds mint straight to the Safe"
    );
    // 2. destinationCaller zero ⇒ receiveMessage is permissionless, which is what
    //    lets the claim be a plain tx with no root, mandate or instruction.
    assert_eq!(
        ev.destinationCaller,
        B256::ZERO,
        "destinationCaller must be bytes32(0)"
    );
    // 3. maxFee zero ⇒ nobody can take a fee, so the mint is exactly 1:1.
    assert!(
        ev.maxFee.is_zero(),
        "maxFee must be 0 for a 1:1 self-claim, got {}",
        ev.maxFee
    );
    // 4. Standard finality.
    assert_eq!(
        ev.minFinalityThreshold,
        cctp::CctpFinality::Standard.min_finality_threshold(),
        "Standard finality (2000) is the default and the only 1:1-legal tier"
    );
    // And the burn moved what we asked, in the token we asked.
    assert_eq!(ev.amount, U256::from(AMOUNT));
    assert_eq!(ev.burnToken, usdc);
    assert_eq!(ev.depositor, module, "the module is the depositor");

    println!("\nALL FOUR ENCODER PROPERTIES HOLD against the emitted event.");
}
