//! Read-only economic grouping for the reviewed Morpho accounting blueprint.
//! Recognize executed argument/data flow, not action names or reserved groupId.
//! Accounting implementations other than the reviewed blueprint remain ungrouped.
use super::{PositionEntry, VALUATION_ACCOUNTING, humanize_u256};
use crate::{
    chain::{RootProvider, module::IERC20},
    instructions::{Action, ActionKind, InstructionLibrary},
};
use alloy::{
    primitives::{Address, B256, U128, U256, keccak256},
    sol_types::SolValue,
};
use std::collections::BTreeMap;

alloy::sol! {
    #[sol(rpc)]
    interface MorphoRead {
        function idToMarketParams(bytes32 id) external view returns (address loanToken, address collateralToken, address oracle, address irm, uint256 lltv);
        function position(bytes32 id, address account) external view returns (uint256 supplyShares, uint128 borrowShares, uint128 collateral);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Unknown,
    Word(Vec<u8>),
    Position,
    Market,
    Collateral,
    BorrowShares,
    TotalShares,
    TotalAssets,
    Debt,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Leg {
    market: B256,
    morpho: Address,
    token: Address,
    debt: bool,
}

fn addresses(chain: u64) -> Option<(Address, Address, Address)> {
    let (tuple, math) = match chain {
        1 => (
            "0x6e2ed2f457c41f38556ab0c2b1185cc9e6563d8d",
            "0x836c9007dbd73fcfc473190304c72b7e39babb91",
        ),
        8453 => (
            "0xc62d6fdc4e77c4d006784bc4805703b37ffcc4b7",
            "0x3d623b199e290358416415ea7e05b635e442e3c0",
        ),
        _ => return None,
    };
    Some((
        "0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb".parse().ok()?,
        tuple.parse().ok()?,
        math.parse().ok()?,
    ))
}

fn word(slot: &Slot) -> Option<&[u8]> {
    match slot {
        Slot::Word(v) if v.len() == 32 => Some(v),
        _ => None,
    }
}
fn uint(slot: &Slot) -> Option<U256> {
    word(slot).map(U256::from_be_slice)
}
fn address(slot: &Slot) -> Option<Address> {
    let w = word(slot)?;
    (w[..12] == [0; 12]).then(|| Address::from_slice(&w[12..]))
}

/// Symbolically follow every command, including tuple-return flags, aliases,
/// overwritten slots and the final reserved output. Only bitmap-committed
/// words may supply fixed arguments. This also supports compiler deduplication
/// when an address word happens to equal a tuple index (the 0x...01 fixture).
fn decode(action: &Action, chain: u64, subject: Address) -> Option<Leg> {
    let i = &action.instruction;
    let (morpho, tuple, math) = addresses(chain)?;
    if action.kind != ActionKind::Accounting
        || i.instruction_type != transpiler::types::InstructionType::Accounting
        || !action.params.is_empty()
        || !i.inputs_slots.is_empty()
        || i.affected_tokens.len() != 1
        || !i.position_tokens.is_empty()
        || i.commands.len() != if i.is_debt { 6 } else { 2 }
    {
        return None;
    }
    let mut slots: Vec<_> = i
        .state
        .iter()
        .enumerate()
        .map(|(n, v)| {
            if n < 128 && !(i.bitmap & (U128::from(1u128 << 127) >> n)).is_zero() {
                Slot::Word(v.to_vec())
            } else {
                Slot::Unknown
            }
        })
        .collect();
    let mut market = None;
    for (step, command) in i.commands.iter().enumerate() {
        let c = command.as_slice();
        let (selector, flags, argc, target) = match step {
            0 => ("position(bytes32,address)", 0x81, 2, morpho),
            1 | 3 | 4 => ("extractElementFromStaticTuple(bytes,uint256)", 1, 2, tuple),
            2 => ("market(bytes32)", 0x81, 1, morpho),
            5 => ("mulDiv(uint256,uint256,uint256)", 1, 3, math),
            _ => return None,
        };
        if c[..4] != keccak256(selector)[..4]
            || c[4] != flags
            || Address::from_slice(&c[12..]) != target
            || c[5 + argc] != 255
            || c[6 + argc..11].iter().any(|v| *v != 0)
        {
            return None;
        }
        let mut args = Vec::new();
        for (n, index) in c[5..5 + argc].iter().enumerate() {
            let tuple_arg = matches!(step, 1 | 3 | 4) && n == 0;
            if (*index & 0x80 != 0) != tuple_arg {
                return None;
            }
            args.push(slots.get(usize::from(*index & 0x7f))?.clone());
        }
        let result = match step {
            0 => {
                if address(&args[1])? != subject || subject.is_zero() {
                    return None;
                }
                let id = B256::from_slice(word(&args[0])?);
                if id.is_zero() {
                    return None;
                }
                market = Some(id);
                Slot::Position
            }
            1 => {
                if args[0] != Slot::Position
                    || uint(&args[1])? != U256::from(if i.is_debt { 1 } else { 2 })
                {
                    return None;
                }
                if i.is_debt {
                    Slot::BorrowShares
                } else {
                    Slot::Collateral
                }
            }
            2 => {
                if B256::from_slice(word(&args[0])?) != market? {
                    return None;
                }
                Slot::Market
            }
            3 | 4 => {
                if args[0] != Slot::Market
                    || uint(&args[1])? != U256::from(if step == 3 { 3 } else { 2 })
                {
                    return None;
                }
                if step == 3 {
                    Slot::TotalShares
                } else {
                    Slot::TotalAssets
                }
            }
            5 => {
                if args != [Slot::BorrowShares, Slot::TotalAssets, Slot::TotalShares] {
                    return None;
                }
                Slot::Debt
            }
            _ => return None,
        };
        if (c[11] & 0x80 != 0) != matches!(step, 0 | 2) {
            return None;
        }
        *slots.get_mut(usize::from(c[11] & 0x7f))? = result;
    }
    if slots.first()?
        != &(if i.is_debt {
            Slot::Debt
        } else {
            Slot::Collateral
        })
        || uint(slots.get(1)?)? != U256::MAX
    {
        return None;
    }
    Some(Leg {
        market: market?,
        morpho,
        token: i.affected_tokens[0],
        debt: i.is_debt,
    })
}

/// Only complete, unambiguous collateral/debt pairs receive grouping metadata.
/// The caller has verified the loaded root against the chain at this block;
/// both accounting values and market/quantity observations use that block.
pub(super) async fn annotate(
    entries: &mut [PositionEntry],
    lib: &InstructionLibrary,
    provider: &RootProvider,
    chain: u64,
    subject: Address,
    block: u64,
    root_matches: bool,
    warnings: &mut Vec<String>,
) {
    if !root_matches {
        return;
    }
    let mut groups: BTreeMap<(Address, B256), Vec<(usize, Leg)>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if !matches!(
            entry.valuation_source.as_str(),
            VALUATION_ACCOUNTING | "unavailable"
        ) || entry.last_accounted_block != block
        {
            continue;
        }
        let mut candidates = lib.iter().filter(|a| {
            a.kind == ActionKind::Accounting
                && a.instruction.position_id.to_string() == entry.position_id
        });
        let Some(action) = candidates.next() else {
            continue;
        };
        if candidates.next().is_some() {
            continue;
        }
        if let Some(leg) = decode(action, chain, subject)
            && leg.debt == entry.is_debt
        {
            groups
                .entry((leg.morpho, leg.market))
                .or_default()
                .push((index, leg));
        }
    }
    for ((morpho, market), legs) in groups {
        if legs.len() != 2
            || legs[0].1.debt == legs[1].1.debt
            || entries[legs[0].0].position_id == entries[legs[1].0].position_id
        {
            continue;
        }
        let read = MorphoRead::new(morpho, provider);
        let Ok(params) = read
            .idToMarketParams(market)
            .block(block.into())
            .call()
            .await
        else {
            warnings.push(format!(
                "Holding grouping unavailable: market parameters could not be verified for {market}"
            ));
            continue;
        };
        let hash = keccak256(
            (
                params.loanToken,
                params.collateralToken,
                params.oracle,
                params.irm,
                params.lltv,
            )
                .abi_encode(),
        );
        if hash != market
            || params.loanToken.is_zero()
            || params.collateralToken.is_zero()
            || legs.iter().any(|(_, l)| {
                l.token
                    != if l.debt {
                        params.loanToken
                    } else {
                        params.collateralToken
                    }
            })
        {
            warnings.push(format!("Holding grouping unavailable: accounting tokens do not match verified market {market}"));
            continue;
        }
        let collateral_token = IERC20::new(params.collateralToken, provider);
        let loan_token = IERC20::new(params.loanToken, provider);
        let collateral_name = collateral_token
            .symbol()
            .block(block.into())
            .call()
            .await
            .unwrap_or_else(|_| params.collateralToken.to_checksum(None));
        let loan_name = loan_token
            .symbol()
            .block(block.into())
            .call()
            .await
            .unwrap_or_else(|_| params.loanToken.to_checksum(None));
        let observed = read
            .position(market, subject)
            .block(block.into())
            .call()
            .await
            .ok();
        let quantity = match (
            observed.as_ref(),
            collateral_token.decimals().block(block.into()).call().await,
        ) {
            (Some(position), Ok(decimals)) => {
                Some(humanize_u256(U256::from(position.collateral), decimals))
            }
            _ => None,
        };
        let identity = format!("morpho:{chain}:{morpho}:{market}:{subject}");
        for (index, leg) in legs {
            let d = &mut entries[index].display;
            if let Some(position) = &observed {
                let nonzero = if leg.debt {
                    position.borrowShares != 0
                } else {
                    position.collateral != 0
                };
                d.holding_evidence = Some(super::HoldingEvidence::observed(
                    nonzero,
                    "morpho_position",
                    block,
                ));
            }
            d.holding_id = Some(identity.clone());
            d.holding_label = Some(format!("{collateral_name} / {loan_name}"));
            d.display_label = Some(if leg.debt {
                loan_name.clone()
            } else {
                collateral_name.clone()
            });
            if !leg.debt {
                d.quantity = quantity.clone();
                d.quantity_unit = quantity.as_ref().map(|_| collateral_name.clone());
            }
            // Source85b debt accounting is not a current repayment quote.
            // No token debt quantity is invented from shares or NAV value.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn fixture(name: &str) -> InstructionLibrary {
        InstructionLibrary::load(&crate::settings::RootfileSource::Local(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/portfolio")
                .join(name),
        ))
        .await
        .unwrap()
    }
    #[tokio::test]
    async fn reviewed_pairs_and_deduplicated_slots_have_identical_market_identity() {
        for (name, subject) in [
            ("morpho-borrow.toml", Address::repeat_byte(0x11)),
            ("morpho-borrow-collision.toml", Address::with_last_byte(1)),
        ] {
            let lib = fixture(name).await;
            let actions: Vec<_> = lib
                .iter()
                .filter(|a| a.kind == ActionKind::Accounting)
                .collect();
            assert_eq!(actions.len(), 2);
            let a = decode(actions[0], 8453, subject).unwrap();
            let b = decode(actions[1], 8453, subject).unwrap();
            assert_eq!(a.market, b.market);
            assert_eq!(a.morpho, b.morpho);
            assert_ne!(a.debt, b.debt);
            assert_ne!(a.token, b.token);
            let mut renamed = actions[0].clone();
            renamed.protocol = "not-used".into();
            renamed.action = "not-used".into();
            renamed.qualified_name = "not-used".into();
            renamed.token = "not-used".into();
            assert_eq!(decode(&renamed, 8453, subject), Some(a));
        }
    }
    #[tokio::test]
    async fn mutated_routing_helpers_outputs_and_uncommitted_inputs_refuse_grouping() {
        let lib = fixture("morpho-borrow.toml").await;
        let subject = Address::repeat_byte(0x11);
        for action in lib.iter().filter(|a| a.kind == ActionKind::Accounting) {
            assert!(decode(action, 8453, subject).is_some());
            assert!(decode(action, 1, subject).is_none());
            assert!(decode(action, 8453, Address::repeat_byte(0x22)).is_none());
            for command in 0..action.instruction.commands.len() {
                for byte in 0..32 {
                    let mut changed = action.clone();
                    changed.instruction.commands[command][byte] ^= 1;
                    let observed = decode(&changed, 8453, subject);
                    // A rerouted fixed bytes32 can denote a different market;
                    // runtime hash/token validation checks that identity. It
                    // must never retain the original pair's identity.
                    assert_ne!(
                        observed,
                        decode(action, 8453, subject),
                        "command {command}, byte {byte}"
                    );
                }
            }
            let mut changed = action.clone();
            changed.instruction.bitmap = U128::ZERO;
            assert!(decode(&changed, 8453, subject).is_none());
            let mut changed = action.clone();
            changed.instruction.is_debt = !changed.instruction.is_debt;
            assert!(decode(&changed, 8453, subject).is_none());
            let mut changed = action.clone();
            changed.instruction.state[1] = alloy::primitives::Bytes::from(vec![0; 32]);
            assert!(decode(&changed, 8453, subject).is_none());
        }
    }
}

#[cfg(all(test, feature = "write"))]
mod read_model_tests {
    use super::*;
    use alloy::providers::{Provider, ProviderBuilder};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    #[tokio::test]
    async fn grouping_requires_verified_market_complete_pair_and_matching_snapshot_root() {
        let subject = Address::repeat_byte(0x11);
        let loan: Address = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
            .parse()
            .unwrap();
        let collateral: Address = "0x2ae3f1ec7f1f5012cfeab0185bfc7aa3cf0dec22"
            .parse()
            .unwrap();
        let params = (
            loan,
            collateral,
            Address::repeat_byte(3),
            Address::repeat_byte(4),
            U256::from(770_000_000_000_000_000u64),
        );
        let market = keccak256(params.abi_encode());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootfile.toml");
        let fixture = include_str!("../../tests/fixtures/portfolio/morpho-borrow.toml").replace(
            "0ca10126f6c94cbd9cf0a48cc9516ae5e3dec5aa68303e6d988ee37c5149bf0d",
            &hex::encode(market),
        );
        std::fs::write(&path, fixture).unwrap();
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
            .await
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let corrupt = Arc::new(AtomicBool::new(false));
        let empty = Arc::new(AtomicBool::new(false));
        let app=axum::Router::new().route("/",axum::routing::post({
            let seen=seen.clone(); let corrupt=corrupt.clone(); let empty=empty.clone();
            move |axum::Json(v):axum::Json<serde_json::Value>| {
                let seen=seen.clone();let corrupt=corrupt.clone();let empty=empty.clone();
                async move {
                    assert_eq!(v["method"],"eth_call");
                    assert_eq!(v["params"][1],"0x2a");
                    seen.lock().unwrap().push(v.clone());
                    let data=v["params"][0]["input"].as_str().or_else(||v["params"][0]["data"].as_str()).unwrap();
                    let selector=&data[2..10];
                    let output=if selector==hex::encode(&keccak256("idToMarketParams(bytes32)")[..4]) {
                        let mut p=params;if corrupt.load(Ordering::SeqCst){p.1=Address::repeat_byte(9)};p.abi_encode()
                    } else if selector==hex::encode(&keccak256("position(bytes32,address)")[..4]) {
                        if empty.load(Ordering::SeqCst) {(U256::ZERO,0u128,0u128).abi_encode()} else {(U256::ZERO,5u128,1_000_000_000_000_000_000u128).abi_encode()}
                    } else if selector==hex::encode(&keccak256("symbol()")[..4]) { "TOKEN".to_string().abi_encode()
                    } else if selector==hex::encode(&keccak256("decimals()")[..4]) { U256::from(18).abi_encode()
                    } else {panic!("Unexpected call selector {selector}")};
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":format!("0x{}",hex::encode(output))}))
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider: RootProvider = ProviderBuilder::new()
            .connect_http(
                format!("http://{}", listener.local_addr().unwrap())
                    .parse()
                    .unwrap(),
            )
            .erased();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let baseline: Vec<_> = lib
            .iter()
            .filter(|a| a.kind == ActionKind::Accounting)
            .map(|a| PositionEntry {
                display: Default::default(),
                position_id: a.instruction.position_id.to_string(),
                label: a.qualified_name.clone(),
                description: String::new(),
                value: "1".into(),
                unit: None,
                valuation_source: VALUATION_ACCOUNTING.into(),
                is_debt: a.instruction.is_debt,
                group_id: "0".into(),
                last_accounted_block: 42,
                exposure_raw: Some(super::super::Signed::with_is_debt(
                    U256::from(1),
                    a.instruction.is_debt,
                )),
                protocol: Some("morpho".into()),
            })
            .collect();
        let mut entries = baseline.clone();
        let mut warnings = vec![];
        annotate(
            &mut entries,
            &lib,
            &provider,
            8453,
            subject,
            42,
            true,
            &mut warnings,
        )
        .await;
        assert!(warnings.is_empty());
        assert!(entries[0].display.holding_id.is_some());
        assert_eq!(entries[0].display.holding_id, entries[1].display.holding_id);
        assert!(
            entries
                .iter()
                .find(|e| e.is_debt)
                .unwrap()
                .display
                .quantity
                .is_none()
        );
        assert_eq!(
            entries
                .iter()
                .find(|e| !e.is_debt)
                .unwrap()
                .display
                .quantity
                .as_deref(),
            Some("1.00")
        );
        assert!(entries.iter().all(|e| {
            e.display
                .holding_evidence
                .as_ref()
                .is_some_and(|h| h.state == "nonzero")
        }));
        // Failed price reads do not hide externally acquired collateral or debt shares.
        let mut unpriced = baseline.clone();
        for entry in &mut unpriced {
            entry.valuation_source = "unavailable".into();
            entry.exposure_raw = None;
            entry.value = "unverifiable".into();
        }
        annotate(
            &mut unpriced,
            &lib,
            &provider,
            8453,
            subject,
            42,
            true,
            &mut vec![],
        )
        .await;
        assert!(unpriced.iter().all(|e| {
            e.display
                .holding_evidence
                .as_ref()
                .is_some_and(|h| h.state == "nonzero")
        }));
        empty.store(true, Ordering::SeqCst);
        annotate(
            &mut unpriced,
            &lib,
            &provider,
            8453,
            subject,
            42,
            true,
            &mut vec![],
        )
        .await;
        assert!(unpriced.iter().all(|e| {
            e.display
                .holding_evidence
                .as_ref()
                .is_some_and(|h| h.state == "zero")
        }));
        empty.store(false, Ordering::SeqCst);
        let cached: Vec<PositionEntry> =
            serde_json::from_str(&serde_json::to_string(&entries).unwrap()).unwrap();
        assert_eq!(cached[0].display.holding_id, entries[0].display.holding_id);
        for (mut incomplete, root_matches) in [
            (baseline[..1].to_vec(), true),
            (
                vec![
                    baseline[0].clone(),
                    baseline[0].clone(),
                    baseline[1].clone(),
                ],
                true,
            ),
            (baseline.clone(), false),
        ] {
            seen.lock().unwrap().clear();
            annotate(
                &mut incomplete,
                &lib,
                &provider,
                8453,
                subject,
                42,
                root_matches,
                &mut vec![],
            )
            .await;
            assert!(incomplete.iter().all(|e| e.display.holding_id.is_none()));
            assert!(seen.lock().unwrap().is_empty());
        }
        corrupt.store(true, Ordering::SeqCst);
        let mut wrong = baseline.clone();
        let mut warnings = vec![];
        annotate(
            &mut wrong,
            &lib,
            &provider,
            8453,
            subject,
            42,
            true,
            &mut warnings,
        )
        .await;
        assert!(wrong.iter().all(|e| e.display.holding_id.is_none()));
        assert!(!warnings.is_empty());
        server.abort();
    }
}
