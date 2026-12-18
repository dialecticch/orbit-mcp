use alloy::primitives::{Address, address};
use serde_json::json;

use super::*;

const OP: Address = address!("00000000000000000000000000000000000000a1");
const GU: Address = address!("00000000000000000000000000000000000000b2");
const AGENT: Address = address!("00000000000000000000000000000000000000c3");

fn row(hyperliquid: bool) -> WaitingStop {
    WaitingStop {
        safe: "base-main".into(),
        chain: "base".into(),
        safe_tx_hash: "0x01".into(),
        tx_builder_json: json!({"transactions": []}),
        safe_app_url: None,
        prepared_unix: 1,
        removed: vec![
            Key {
                address: OP,
                role: Role::Operator,
                own: true,
            },
            Key {
                address: GU,
                role: Role::Guardian,
                own: true,
            },
        ],
        still_able: vec![],
        hyperliquid_names: if hyperliquid {
            vec!["orbit".into()]
        } else {
            vec![]
        },
    }
}

fn roles(ops: &[Address], gus: &[Address]) -> OnChainRoles {
    OnChainRoles {
        operators: ops.iter().copied().collect(),
        guardians: gus.iter().copied().collect(),
    }
}

fn hl_listed(names: &[&str]) -> HyperliquidSide {
    HyperliquidSide::Read(HyperliquidRead {
        listed: names
            .iter()
            .map(|n| Signer {
                address: AGENT,
                name: (*n).into(),
            })
            .collect(),
        own_agent: AGENT,
    })
}

// Condition 1: a module that couldn't be read back is never "removed".
#[test]
fn unread_module_is_unchecked_never_done() {
    let r = row(false);
    let (v, drop) = check_view(
        "Base",
        &r,
        None,
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["module"]["state"], "unchecked");
    assert_ne!(v["state"], "done");
    assert!(!after(&r, None, &HyperliquidSide::NotHyperEvm).module_keys_gone);
}

#[test]
fn module_done_only_when_read_back_shows_keys_gone() {
    let r = row(false);
    let still = roles(&[OP], &[]);
    let (v, drop) = check_view(
        "Base",
        &r,
        Some(&still),
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["module"]["state"], "waiting");
    let gone = roles(&[], &[]);
    let (v, drop) = check_view(
        "Base",
        &r,
        Some(&gone),
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    assert!(drop);
    assert_eq!(v["state"], "done");
    assert!(
        v["module"]["sentence"]
            .as_str()
            .unwrap()
            .contains("removed on Base")
    );
}

#[test]
fn keys_left_listed_when_done() {
    let mut r = row(false);
    r.still_able = vec![Key {
        address: AGENT,
        role: Role::Guardian,
        own: false,
    }];
    let (v, _) = check_view(
        "Base",
        &r,
        Some(&roles(&[], &[AGENT])),
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    let left = v["module"]["keys_left"].as_str().unwrap();
    assert!(left.starts_with("Still able to act in your wallet on Base:"));
    assert!(left.contains("can pause"));
}

// Condition 2: an orders read that failed never says "done" on Hyperliquid.
#[test]
fn unreadable_orders_refuse_done() {
    let r = row(true);
    let gone = roles(&[], &[]);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&gone),
        &hl_listed(&[]),
        &OrdersRead::Unreadable,
    );
    assert!(!drop);
    assert_eq!(v["hyperliquid"]["state"], "orders_unreadable");
    assert_ne!(v["state"], "done");
}

#[test]
fn hyperliquid_unreadable_is_pending_not_removed() {
    let r = row(true);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&roles(&[], &[])),
        &HyperliquidSide::Unreadable,
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["hyperliquid"]["state"], "pending");
    assert_eq!(v["hyperliquid"]["buttons"], json!(["Check again"]));
    assert!(
        v["hyperliquid"]["sentence"]
            .as_str()
            .unwrap()
            .ends_with("Press Check again to see if it's done.")
    );
}

#[test]
fn hyperliquid_still_listed_after_module_done() {
    let r = row(true);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&roles(&[], &[])),
        &hl_listed(&["Orbit"]),
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["hyperliquid"]["state"], "still_listed");
    assert_eq!(
        v["hyperliquid"]["buttons"],
        json!(["Check again", "Prepare it again"])
    );
}

// N2: the done text lists the orders Orbit placed and can find; never claims an empty book.
#[test]
fn hyperliquid_done_lists_orders_and_never_claims_empty_book() {
    let r = row(true);
    let gone = roles(&[], &[]);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&gone),
        &hl_listed(&[]),
        &OrdersRead::Resting(vec![7, 9]),
    );
    assert!(drop);
    let s = v["hyperliquid"]["sentence"].as_str().unwrap();
    assert!(s.contains("Orders Orbit placed and can find"));
    assert!(s.contains("order 7, order 9"));
    let (v, _) = check_view(
        "HyperEVM",
        &r,
        Some(&gone),
        &hl_listed(&[]),
        &OrdersRead::Resting(vec![]),
    );
    let s = v["hyperliquid"]["sentence"]
        .as_str()
        .unwrap()
        .to_lowercase();
    assert!(!s.contains("no open orders") && !s.contains("book is empty"));
    assert!(s.contains("can't find any order it placed"));
}

// N1: a NoStep passes through as its own state, not as a plan.
#[test]
fn no_step_passes_through() {
    let v = no_step_view("Base", &NoStep::HyperliquidUnreadable);
    assert_eq!(v["state"], "unreadable");
    let v = no_step_view(
        "Base",
        &NoStep::HyperliquidNameUnremovable {
            names: vec!["x y".into()],
            removed: vec![],
        },
    );
    assert_eq!(v["state"], "hyperliquid_name_unremovable");
    let v = no_step_view(
        "Base",
        &NoStep::NothingToRemove {
            still_able: vec![Key {
                address: OP,
                role: Role::Operator,
                own: false,
            }],
            hyperliquid_still_able: vec![],
        },
    );
    assert_eq!(v["state"], "nothing_to_remove");
    let other = v["other_keys"].as_str().unwrap();
    assert!(other.contains("still able to act"));
    // The sentence names the key the way the rest of the page does.
    let full = OP.to_checksum(None);
    assert!(other.contains(&format!("{}…{}", &full[..6], &full[full.len() - 4..])));
    assert!(!other.contains(&full));
}

#[test]
fn close_first_is_one_line_never_blocking() {
    assert_eq!(close_first(&[]), None);
    assert_eq!(
        close_first(&["Savings".into()]).unwrap(),
        "If Savings still holds money, close it first. After this step Orbit can't move money out of it; you'd do it in the Safe app."
    );
    assert!(
        close_first(&["A".into(), "B".into()])
            .unwrap()
            .starts_with("If A or B still holds money")
    );
    assert!(
        close_first(&["A".into(), "B".into(), "C".into()])
            .unwrap()
            .starts_with("If A, B or C still holds money")
    );
}

#[test]
fn raw_action_names_core_writer() {
    assert!(raw_action().contains(&hl::CORE_WRITER.to_string()));
    assert!(raw_action().contains("Remove Orbit's Hyperliquid key"));
}

#[test]
fn records_keep_one_row_per_safe_and_forget() {
    let dir = tempfile::tempdir().unwrap();
    remember(dir.path(), row(false)).unwrap();
    let mut second = row(true);
    second.safe_tx_hash = "0x02".into();
    remember(dir.path(), second).unwrap();
    let rows = waiting(dir.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].safe_tx_hash, "0x02");
    let item = need_item(&rows[0]);
    assert_eq!(item.id, "stop-for-good:base-main");
    assert_eq!(item.kind, "signature");
    forget(dir.path(), "base-main").unwrap();
    assert!(waiting(dir.path()).is_empty());
}

#[test]
fn damaged_records_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner-page").join("stop-for-good.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"not json").unwrap();
    assert!(waiting(dir.path()).is_empty());
    assert!(remember(dir.path(), row(false)).is_err());
    assert!(forget(dir.path(), "base-main").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"not json");
}

#[test]
fn body_rejects_unknown_fields() {
    assert!(serde_json::from_value::<Body>(json!({"action": "prepare", "safe": "a"})).is_ok());
    assert!(
        serde_json::from_value::<Body>(json!({"action": "prepare", "safe": "a", "calls": []}))
            .is_err()
    );
    assert!(serde_json::from_value::<Body>(json!({"action": "sign", "safe": "a"})).is_err());
}

// N3 and condition 2: a record or book that can't be read is never "no orders".
#[test]
fn orders_read_fails_closed() {
    let mut placed = std::collections::BTreeMap::new();
    placed.insert(
        0u32,
        std::collections::BTreeMap::from([(5u64, 1u64), (6, 1)]),
    );
    assert_eq!(
        orders_read(Err("corrupt"), Ok(&[5])),
        OrdersRead::Unreadable
    );
    assert_eq!(
        orders_read(Ok(&placed), Err("down")),
        OrdersRead::Unreadable
    );
    assert_eq!(
        orders_read(Ok(&placed), Ok(&[6, 8])),
        OrdersRead::Resting(vec![6])
    );
}

// One all-or-nothing box on the page, so the line asks for that box.
#[test]
fn other_keys_line_names_the_one_box() {
    let keys = [Key {
        address: OP,
        role: Role::Operator,
        own: false,
    }];
    let line = other_keys("Base", &keys, &[]).unwrap();
    assert!(line.ends_with("Tick the box to remove them too."));
    assert!(!line.contains("Tick any"));
    assert_eq!(other_keys("Base", &[], &[]), None);
}

// ── role_candidates: saved history plus a short capped tail, never the deploy block ──

mod old_module {
    use super::super::*;
    use crate::indexer::{EventRow, IndexerStore};
    use alloy::primitives::{Address, B256, address};
    use alloy::providers::{Provider, ProviderBuilder};
    use alloy::sol_types::SolEvent;
    use std::sync::{Arc, Mutex};

    const MODULE: Address = address!("5AfE00000000000000000000000000000000b001");
    /// Deployed millions of blocks before head, as on HyperEVM.
    const DEPLOY_BLOCK: u64 = 48_873_937;
    const HEAD: u64 = 54_072_035;
    const CHUNK: u64 = 2_000;
    const OP: Address = address!("00000000000000000000000000000000000000a1");
    const GU: Address = address!("00000000000000000000000000000000000000b2");
    const LEGACY_GU: Address = address!("00000000000000000000000000000000000000d4");
    const TAIL_GU: Address = address!("00000000000000000000000000000000000000e5");
    const LEGACY_BLOCK: u64 = 49_000_000;
    /// A guardian added on a new module after the switch block (Security F1).
    const MID_GU: Address = address!("00000000000000000000000000000000000000f6");
    const MID_BLOCK: u64 = HEAD - 5 * CHUNK;

    fn word(a: Address) -> String {
        format!("{:?}", B256::left_padding_from(a.as_slice()))
    }

    fn log(topic: B256, who: Address, block: u64) -> serde_json::Value {
        serde_json::json!({
            "address": format!("{MODULE:?}"),
            "topics": [format!("{topic:?}"), word(who)],
            "data": "0x",
            "blockNumber": format!("0x{block:x}"),
            "transactionHash": format!("0x{:064x}", block),
            "transactionIndex": "0x0",
            "blockHash": format!("0x{:064x}", block + 1),
            "logIndex": "0x0",
            "removed": false
        })
    }

    /// A network at HEAD. Every eth_getLogs range is recorded; the legacy block
    /// and the last tail chunk each hold one guardian event.
    async fn rpc() -> (
        alloy::providers::DynProvider,
        Arc<Mutex<Vec<(u64, u64)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let ranges: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
        let seen = ranges.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(move |axum::Json(rpc): axum::Json<serde_json::Value>| {
                let seen = seen.clone();
                async move {
                    let one = |m: &serde_json::Value| -> serde_json::Value {
                        let hex = |v: &serde_json::Value| {
                            u64::from_str_radix(
                                v.as_str().unwrap_or("0x0").trim_start_matches("0x"),
                                16,
                            )
                            .unwrap()
                        };
                        let result = match m["method"].as_str().unwrap_or_default() {
                            "eth_chainId" => serde_json::json!("0x3e7"),
                            "eth_blockNumber" => serde_json::json!(format!("0x{HEAD:x}")),
                            "eth_getLogs" => {
                                let f = &m["params"][0];
                                let (from, to) = (hex(&f["fromBlock"]), hex(&f["toBlock"]));
                                seen.lock().unwrap().push((from, to));
                                let added = IMakinaXModule::GuardianAdded::SIGNATURE_HASH;
                                let mut out = vec![];
                                if (from..=to).contains(&LEGACY_BLOCK) {
                                    out.push(log(added, LEGACY_GU, LEGACY_BLOCK));
                                }
                                if (from..=to).contains(&MID_BLOCK) {
                                    out.push(log(added, MID_GU, MID_BLOCK));
                                }
                                if (from..=to).contains(&HEAD) {
                                    out.push(log(added, TAIL_GU, HEAD));
                                }
                                serde_json::Value::Array(out)
                            }
                            _ => serde_json::Value::Null,
                        };
                        serde_json::json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
                    };
                    axum::Json(match rpc.as_array() {
                        Some(batch) => serde_json::Value::Array(batch.iter().map(one).collect()),
                        None => one(&rpc),
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let provider = ProviderBuilder::new()
            .connect_http(url.parse().unwrap())
            .erased();
        (provider, ranges, server)
    }

    fn store() -> (tempfile::TempDir, Mutex<IndexerStore>) {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("idx.sqlite3")).unwrap();
        (dir, Mutex::new(store))
    }

    fn event(block: u64, kind: &str, payload: serde_json::Value) -> EventRow {
        EventRow {
            machine: "m".into(),
            block,
            tx_hash: format!("0x{block:064x}"),
            log_index: 0,
            kind: kind.into(),
            initiator: "external".into(),
            payload_json: payload.to_string(),
            ts_unix: None,
        }
    }

    /// An old module: the read uses saved history, refetches the one legacy row's
    /// block, scans only the short tail past the checkpoint, and never goes near
    /// the deploy block.
    #[tokio::test]
    async fn an_old_module_is_read_without_a_scan_from_the_deploy_block() {
        let (_dir, history) = store();
        {
            let s = history.lock().unwrap();
            s.set_checkpoint("m", HEAD - 3 * CHUNK).unwrap();
            s.insert_event(&event(
                DEPLOY_BLOCK + 10,
                "OperatorAdded",
                serde_json::json!({"operator": format!("{OP:?}")}),
            ))
            .unwrap();
            s.insert_event(&event(
                DEPLOY_BLOCK + 11,
                "GuardianAdded",
                serde_json::json!({"guardian": format!("{GU:?}")}),
            ))
            .unwrap();
            // Synced before this release knew guardian events: kept as unknown.
            s.insert_event(&event(
                LEGACY_BLOCK,
                "unknown",
                serde_json::json!({
                    "topic0": format!("{:?}", IMakinaXModule::GuardianAdded::SIGNATURE_HASH)
                }),
            ))
            .unwrap();
        }
        let (provider, ranges, server) = rpc().await;
        let found = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap();
        server.abort();
        assert_eq!(
            found,
            [OP, GU, LEGACY_GU, TAIL_GU].into_iter().collect(),
            "saved rows, the legacy refetch and the tail all count"
        );
        let ranges = ranges.lock().unwrap().clone();
        assert!(
            ranges.len() <= 1 + MAX_TAIL_CHUNKS as usize,
            "bounded calls: {ranges:?}"
        );
        assert!(ranges.contains(&(LEGACY_BLOCK, LEGACY_BLOCK)));
        for (from, to) in &ranges {
            assert!(to - from < CHUNK, "chunked: {from}..{to}");
            assert!(
                *from == LEGACY_BLOCK || *from > HEAD - 3 * CHUNK,
                "only the tail past the checkpoint: {from}"
            );
            assert_ne!(*from, DEPLOY_BLOCK);
        }
    }

    #[tokio::test]
    async fn no_checkpoint_is_an_error_not_a_full_scan() {
        let (_dir, history) = store();
        let (provider, ranges, server) = rpc().await;
        let err = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(err, "history not synced yet");
        assert!(ranges.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_checkpoint_far_behind_head_is_an_error_not_a_long_scan() {
        let (_dir, history) = store();
        history
            .lock()
            .unwrap()
            .set_checkpoint("m", DEPLOY_BLOCK)
            .unwrap();
        let (provider, ranges, server) = rpc().await;
        let err = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(err, "history too far behind");
        assert!(ranges.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn too_many_legacy_rows_ask_for_a_rebuild() {
        let (_dir, history) = store();
        {
            let s = history.lock().unwrap();
            s.set_checkpoint("m", HEAD).unwrap();
            for i in 0..=MAX_LEGACY_BLOCKS as u64 {
                s.insert_event(&event(
                    LEGACY_BLOCK + i,
                    "unknown",
                    serde_json::json!({
                        "topic0": format!("{:?}", IMakinaXModule::GuardianRemoved::SIGNATURE_HASH)
                    }),
                ))
                .unwrap();
            }
        }
        let (provider, ranges, server) = rpc().await;
        let err = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(err, "history needs a rebuild");
        assert!(ranges.lock().unwrap().is_empty());
    }

    /// PR 164 R1: a role granted on the new module between its creation and the switch is found
    /// even when the stored history (synced past it on the old config) doesn't hold it.
    fn switched(at: Option<u64>, to: Address, deployed: Option<u64>) -> Mutex<IndexerStore> {
        let (dir, history) = store();
        std::mem::forget(dir);
        {
            let s = history.lock().unwrap();
            s.set_checkpoint("m", HEAD).unwrap();
            crate::indexer::event_sync::record_module_switch(&s, "m", to, at).unwrap();
            if let Some(b) = deployed {
                s.set_flag(
                    &crate::indexer::event_sync::deploy_cache_key("m"),
                    &b.to_string(),
                )
                .unwrap();
            }
        }
        history
    }

    #[tokio::test]
    async fn a_role_set_on_the_new_module_before_the_switch_is_read_from_the_chain() {
        let history = switched(Some(HEAD - 4 * CHUNK), MODULE, Some(HEAD - 8 * CHUNK));
        history
            .lock()
            .unwrap()
            .set_checkpoint("m", HEAD - 3 * CHUNK)
            .unwrap();
        let (provider, ranges, server) = rpc().await;
        let found = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap();
        server.abort();
        assert!(found.contains(&MID_GU), "{found:?}");
        let ranges = ranges.lock().unwrap().clone();
        assert!(ranges.iter().any(|(f, t)| (*f..=*t).contains(&MID_BLOCK)));
        assert!(
            ranges.iter().all(|(f, t)| t - f < CHUNK),
            "chunked: {ranges:?}"
        );
    }

    /// Security F1: the old-config sync wrote a checkpoint past the switch; a role set on the new
    /// module between the switch and that checkpoint is still listed.
    #[tokio::test]
    async fn a_role_set_after_the_switch_but_before_a_stale_checkpoint_is_listed() {
        let history = switched(Some(HEAD - 6 * CHUNK), MODULE, Some(HEAD - 8 * CHUNK));
        history
            .lock()
            .unwrap()
            .set_checkpoint("m", HEAD - 4 * CHUNK)
            .unwrap();
        let (provider, _, server) = rpc().await;
        let found = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap();
        server.abort();
        assert!(found.contains(&MID_GU), "{found:?}");
    }

    #[tokio::test]
    async fn a_switch_to_another_module_is_not_read() {
        let other = address!("5AfE00000000000000000000000000000000b002");
        let history = switched(
            Some(LEGACY_BLOCK + CHUNK),
            other,
            Some(LEGACY_BLOCK - CHUNK),
        );
        let (provider, ranges, server) = rpc().await;
        let found = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap();
        server.abort();
        assert!(!found.contains(&LEGACY_GU));
        assert!(
            !ranges
                .lock()
                .unwrap()
                .iter()
                .any(|(f, t)| (*f..=*t).contains(&LEGACY_BLOCK))
        );
    }

    #[tokio::test]
    async fn a_switch_window_unknown_or_too_long_asks_for_a_rebuild() {
        for (at, deployed) in [
            (Some(LEGACY_BLOCK), None),
            (None, Some(DEPLOY_BLOCK)),
            (
                Some(LEGACY_BLOCK + MAX_TAIL_CHUNKS * CHUNK),
                Some(LEGACY_BLOCK),
            ),
        ] {
            let history = switched(at, MODULE, deployed);
            let (provider, ranges, server) = rpc().await;
            let err = role_candidates(&history, &provider, "m", MODULE, CHUNK)
                .await
                .unwrap_err();
            server.abort();
            assert_eq!(err, "history needs a rebuild", "{at:?} {deployed:?}");
            assert!(ranges.lock().unwrap().is_empty());
        }
        // A record that can't be read is not "no switch".
        let (_dir, history) = store();
        {
            let s = history.lock().unwrap();
            s.set_checkpoint("m", HEAD).unwrap();
            s.set_flag(
                &crate::indexer::event_sync::module_switch_key("m"),
                "garbled",
            )
            .unwrap();
        }
        let (provider, _, server) = rpc().await;
        let err = role_candidates(&history, &provider, "m", MODULE, CHUNK)
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(err, "history needs a rebuild");
    }
}
