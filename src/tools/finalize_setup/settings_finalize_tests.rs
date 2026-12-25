//! Finalize adopts the settings the owner signed, end to end, against a mock chain: the real
//! config rewrite, refresh and live-library proof.
use super::super::{
    Binding, PreviousRoot, ReviewKind, SavedArtifact, artifact_path, binding_path, discard,
};
use super::*;
use crate::onboard::batch_show::ShownCall;
use crate::settings_consent::{
    AdoptOutcome, Bound, Composition, How, Kind, RowsContext, read_ledger,
};
use alloy::primitives::{U256, keccak256};
use std::sync::{Arc, Mutex};

const VAULT_A: &str = "139413950872178327618780794029720272648";
const VAULT_B: &str = "124950897666043067778490963210168271104";
const OP: &str = "0x0000000000000000000000000000000000000011";
const GUARD: &str = "0x0000000000000000000000000000000000000022";
const SAFE: &str = "0x0000000000000000000000000000000000000001";
const MODULE: &str = "0x0000000000000000000000000000000000000002";
const PREVIOUS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/uniswap-x-filler-20260617.toml"
);
const NEXT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/base_rootfile.toml"
);

fn selector(sig: &str) -> String {
    hex::encode(&keccak256(sig.as_bytes())[..4])
}

/// A chain that answers as Ethereum with the module root in `live`. A request whose method or call selector is `refused` gets an RPC error, and
/// the Safe has executed the approval in `ran`, if any.
async fn chain_refusing(
    live: Arc<Mutex<B256>>,
    refused: Arc<Mutex<String>>,
    ran: Arc<Mutex<Option<B256>>>,
) -> String {
    use axum::{Json, Router, routing::post};
    let root = selector("allowedInstrRoot()");
    let app = Router::new().route(
        "/",
        post(move |Json(request): Json<serde_json::Value>| {
            let live = live.clone();
            let root = root.clone();
            let refused = refused.lock().unwrap().clone();
            let ran = *ran.lock().unwrap();
            async move {
                let call = request["params"][0]["input"]
                    .as_str()
                    .or_else(|| request["params"][0]["data"].as_str())
                    .unwrap_or_default()
                    .trim_start_matches("0x")
                    .to_string();
                if !refused.is_empty()
                    && (request["method"] == refused.as_str() || call.starts_with(&refused))
                {
                    return Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],
                        "error":{"code":-32000,"message":"connection dropped"}}));
                }
                let word = |v: U256| serde_json::json!(format!("0x{v:064x}"));
                let block_hash = B256::repeat_byte(0x64);
                let logs = |digest: B256| {
                    serde_json::json!([{"address": SAFE,
                        "topics": [keccak256("ExecutionSuccess(bytes32,uint256)"), digest],
                        "data": format!("0x{}", "00".repeat(32)), "blockNumber": "0x64",
                        "blockHash": block_hash, "transactionHash": B256::repeat_byte(0x77),
                        "transactionIndex": "0x0", "logIndex": "0x0", "removed": false}])
                };
                let block = || {
                    let mut block =
                        alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                    block.header.inner.number = 100;
                    block.header.inner.timestamp = chrono::Utc::now().timestamp() as u64;
                    if ran.is_some() {
                        block.header.hash = block_hash;
                    }
                    serde_json::to_value(block).unwrap()
                };
                // The proof that an approval never ran: its history and the block, in one request.
                if let Some(both) = request.as_array() {
                    let answers = both.iter().map(|q| {
                        let result = if q["method"] == "eth_getLogs" {
                            ran.map_or(serde_json::json!([]), logs)
                        } else {
                            block()
                        };
                        serde_json::json!({"jsonrpc":"2.0","id":q["id"],"result":result})
                    });
                    return Json(answers.collect());
                }
                let result = match request["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => serde_json::json!("0x1"),
                    "eth_blockNumber" => serde_json::json!("0x64"),
                    "eth_getBlockByNumber" => block(),
                    "eth_call" => {
                        let tx = &request["params"][0];
                        let input = tx["input"]
                            .as_str()
                            .or_else(|| tx["data"].as_str())
                            .unwrap_or_default()
                            .trim_start_matches("0x")
                            .to_string();
                        if input.starts_with(&root) {
                            serde_json::json!(format!("{:?}", *live.lock().unwrap()))
                        } else if input.starts_with(&selector("nonce()")) {
                            word(U256::from(u8::from(ran.is_some())))
                        } else {
                            // isModuleEnabled / isOperator and anything else: true.
                            word(U256::from(1))
                        }
                    }
                    "eth_getLogs" => ran.map_or(serde_json::json!([]), logs),
                    "eth_getTransactionReceipt" if ran.is_some() => serde_json::json!({
                        "transactionHash": B256::repeat_byte(0x77), "transactionIndex": "0x0",
                        "blockHash": block_hash, "blockNumber": "0x64", "from": OP, "to": SAFE,
                        "cumulativeGasUsed": "0x1", "gasUsed": "0x1", "effectiveGasPrice": "0x1",
                        "contractAddress": null, "logs": logs(ran.unwrap_or_default()),
                        "logsBloom": format!("0x{}", "00".repeat(256)), "type": "0x2",
                        "status": "0x1"}),
                    "eth_getCode" => serde_json::json!("0x01"),
                    _ => serde_json::Value::Null,
                };
                Json(serde_json::json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

pub(in crate::tools::finalize_setup) struct World {
    pub(in crate::tools::finalize_setup) _dir: tempfile::TempDir,
    pub(in crate::tools::finalize_setup) svc: Service,
    pub(in crate::tools::finalize_setup) state: std::path::PathBuf,
    pub(in crate::tools::finalize_setup) next: crate::instructions::InstructionLibrary,
    pub(in crate::tools::finalize_setup) next_path: std::path::PathBuf,
    pub(in crate::tools::finalize_setup) live: Arc<Mutex<B256>>,
    /// The approval the Safe has executed.
    #[allow(dead_code)]
    ran: Arc<Mutex<Option<B256>>>,
}

/// A configured `demo` Safe on Ethereum. `rooted`: its config carries the
/// previous rootfile (a root update); otherwise it is a first setup.
pub(in crate::tools::finalize_setup) async fn world(rooted: bool) -> World {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let live = Arc::new(Mutex::new(B256::ZERO));
    let ran = Arc::new(Mutex::new(None));
    let url = chain_refusing(live.clone(), Default::default(), ran.clone()).await;
    let rootfile = if rooted {
        format!("rootfile = \"local:{PREVIOUS}\"\n")
    } else {
        String::new()
    };
    let toml = format!(
        "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n\n[rpc_urls]\nmainnet = \"{url}\"\n\n[safes.demo]\nchain = \"mainnet\"\nsafe = \"{SAFE}\"\nmodule = \"{MODULE}\"\noperator_address = \"{OP}\"\n{rootfile}default_context = true\n",
        db = root.join("t.db").display(),
        audit = root.join("audit.jsonl").display(),
    );
    std::fs::write(root.join("config.toml"), &toml).unwrap();
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(root.clone());
    settings.owner.token_file = root.join("owner-token");
    settings.config_path = Some(root.join("config.toml"));
    let svc = Service::new(settings).await.unwrap();
    let calibers = root.join("calibers");
    std::fs::create_dir_all(&calibers).unwrap();
    let next_path = calibers.join("demo-1.rootfile.toml");
    std::fs::copy(NEXT, &next_path).unwrap();
    let next = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(next_path.clone()),
    )
    .await
    .unwrap();
    World {
        _dir: dir,
        svc,
        state: root,
        next,
        next_path,
        live,
        ran,
    }
}

pub(in crate::tools::finalize_setup) fn safe() -> Address {
    SAFE.parse().unwrap()
}
fn position(id: &str, source: &str, key: &str) -> crate::compose::CaliberPosition {
    crate::compose::CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: String::new(),
        instruction_key: key.into(),
        vars: Default::default(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: Vec::new(),
    }
}

/// The snapshot a compose would seal: gas on VAULT_A, transfers on VAULT_B.
pub(in crate::tools::finalize_setup) fn settings(w: &World, with_transfers: bool) -> Snapshot {
    let gas = crate::gas_top_up::save_scoped(
        &w.state,
        "mainnet",
        crate::gas_top_up::defaults("mainnet").unwrap(),
        Some(safe()),
    )
    .unwrap();
    let (values, approval) = crate::gas_top_up::bind_for_batch(&gas, "mainnet", OP, GUARD).unwrap();
    let mut bound = vec![Bound::gas(&values, approval)];
    let mut composed = vec![position(
        VAULT_A,
        "package:dialectic/gas-top-up",
        "gas-top-up",
    )];
    if with_transfers {
        let pairs = crate::erc20_allowlist::save_scoped(
            &w.state,
            "mainnet",
            vec![crate::erc20_allowlist::Erc20AllowlistEntry {
                token_address: Address::repeat_byte(4).to_checksum(None),
                recipient: Address::repeat_byte(5).to_checksum(None),
            }],
            Some(safe()),
        )
        .unwrap();
        let (values, approval) = crate::erc20_allowlist::bind_for_batch(&pairs, "mainnet").unwrap();
        bound.push(Bound::token_transfers(&values, approval));
        composed.push(position(
            VAULT_B,
            crate::erc20_allowlist::SOURCE,
            "transfer",
        ));
    }
    crate::settings_consent::build_snapshot(Composition {
        root: w.next.root(),
        chain_id: 1,
        safe: safe(),
        existing: &[],
        composed: &composed,
        library: &w.next,
        bound,
        skipped: vec![],
        agent_skipped_markets: false,
        ctx: RowsContext {
            chain: "mainnet".into(),
            chain_id: 1,
            ..Default::default()
        },
        also: Vec::new(),
    })
    .unwrap()
    .unwrap()
}

pub(in crate::tools::finalize_setup) async fn binding(
    w: &World,
    snapshot: Option<Snapshot>,
    update: bool,
) -> Binding {
    let previous = if update {
        let old = crate::instructions::InstructionLibrary::load(
            &crate::settings::RootfileSource::Local(PREVIOUS.into()),
        )
        .await
        .unwrap();
        Some(PreviousRoot {
            source: format!("local:{PREVIOUS}"),
            root: old.root(),
            file_hash: keccak256(std::fs::read(PREVIOUS).unwrap()),
        })
    } else {
        None
    };
    Binding {
        machine: "demo".into(),
        chain: "mainnet".into(),
        chain_id: 1,
        safe: safe(),
        module: MODULE.parse().unwrap(),
        rootfile: w.next_path.canonicalize().unwrap(),
        file_hash: keccak256(std::fs::read(&w.next_path).unwrap()),
        root: w.next.root(),
        from_block: 1,
        preimage: BatchPreimage {
            safe: safe(),
            chain_id: 1,
            nonce: 0,
            calls: vec![ShownCall {
                to: MODULE.parse().unwrap(),
                data: "0x01".into(),
                value: U256::ZERO,
            }],
            value_route: false,
        },
        previous,
        finalized: false,
        kind: ReviewKind::Root,
        settings: snapshot,
    }
}

pub(in crate::tools::finalize_setup) fn write_pointer(w: &World, b: &Binding) {
    let path = binding_path(&w.state, "demo");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(b).unwrap()).unwrap();
}

pub(in crate::tools::finalize_setup) fn body(r: &rmcp::model::CallToolResult) -> serde_json::Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

/// Executed: the signed settings become the Safe's approved values, once.
#[tokio::test]
async fn a_root_update_that_ran_adopts_its_settings_idempotently() {
    let w = world(true).await;
    let snap = settings(&w, false);
    let b = binding(&w, Some(snap.clone()), true).await;
    write_pointer(&w, &b);
    *w.live.lock().unwrap() = w.next.root();
    assert!(
        crate::gas_top_up::load_scoped(&w.state, "mainnet", Some(safe()))
            .unwrap()
            .confirmed
            .is_none(),
        "no chat confirmation was ever asked for"
    );
    let first = body(&w.svc.finalize_reviewed_root_update("demo").await.unwrap());
    assert_eq!(first["finalization"]["finalized"], true, "{first}");
    assert_eq!(
        first["settings_adoption"][0]["outcome"], "adopted",
        "{first}"
    );
    assert_eq!(
        first["owner_settings_summary"],
        crate::settings_consent::ALL_ACTIVE
    );
    let draft = crate::gas_top_up::load_scoped(&w.state, "mainnet", Some(safe())).unwrap();
    crate::gas_top_up::require_confirmed(&draft, "mainnet", OP, GUARD).unwrap();
    let row = read_ledger(&w.state, safe(), Kind::GasTopUp, "eth")
        .unwrap()
        .unwrap();
    assert_eq!(row.how, How::SignedBatch);
    assert_eq!(
        row.safe_tx_hash,
        crate::onboard::batch_show::digest(&b.preimage).ok()
    );
    // A repeated finalize (a crash repair) adopts nothing new.
    let again = body(&w.svc.finalize_reviewed_root_update("demo").await.unwrap());
    assert_eq!(
        again["settings_adoption"][0]["outcome"], "already",
        "{again}"
    );
    // The status read sees nothing left to adopt.
    assert_eq!(status(&w.state, Some(&snap))["adoption_pending"], false);
    assert_eq!(
        w.svc
            .settings_approval(Kind::GasTopUp, "mainnet", Some("demo"), Some(safe()))["state"],
        "approved_with_batch"
    );
}

/// Edited after the batch was bound: the signed values are live, the newer
/// draft stays waiting and is never overwritten.
#[tokio::test]
async fn an_edit_after_the_batch_stays_waiting() {
    let w = world(true).await;
    let snap = settings(&w, false);
    write_pointer(&w, &binding(&w, Some(snap), true).await);
    let mut newer = crate::gas_top_up::defaults("mainnet").unwrap();
    newer.operator_amount = "0.009".into();
    let edited = crate::gas_top_up::save_scoped(&w.state, "mainnet", newer, Some(safe())).unwrap();
    *w.live.lock().unwrap() = w.next.root();
    let answer = body(&w.svc.finalize_reviewed_root_update("demo").await.unwrap());
    assert_eq!(answer["finalization"]["finalized"], true);
    assert_eq!(
        answer["settings_adoption"][0]["outcome"],
        "draft_changed_since"
    );
    assert_eq!(
        answer["owner_settings_summary"],
        crate::settings_consent::CHANGED_SINCE
    );
    assert_eq!(
        crate::gas_top_up::load_scoped(&w.state, "mainnet", Some(safe())).unwrap(),
        edited
    );
    assert_eq!(
        w.svc
            .settings_approval(Kind::GasTopUp, "mainnet", Some("demo"), Some(safe()))["state"],
        "changed_after_batch"
    );
}

/// Leaves the live library cannot prove: activation still happens, the
/// settings stay waiting, and the refusal is audited.
#[tokio::test]
async fn unproven_leaves_never_adopt_and_never_block_activation() {
    let w = world(true).await;
    let mut snap = settings(&w, false);
    snap.entries[0].position_ids = vec!["1".into()];
    snap.entries[0].leaf_digest =
        crate::settings_consent::leaf_digest(&w.next, &snap.entries[0].position_ids);
    let snap = Snapshot::seal(snap.root, snap.entries, snap.owner_text).unwrap();
    write_pointer(&w, &binding(&w, Some(snap), true).await);
    *w.live.lock().unwrap() = w.next.root();
    let answer = body(&w.svc.finalize_reviewed_root_update("demo").await.unwrap());
    assert_eq!(
        answer["finalization"]["finalized"], true,
        "activation is never blocked"
    );
    assert_eq!(
        answer["settings_adoption"][0]["outcome"],
        "not_in_live_root"
    );
    assert_eq!(
        answer["owner_settings_summary"],
        crate::settings_consent::NOT_MATCHED
    );
    assert!(
        crate::gas_top_up::load_scoped(&w.state, "mainnet", Some(safe()))
            .unwrap()
            .confirmed
            .is_none()
    );
    let audit = std::fs::read_to_string(w.state.join("audit.jsonl")).unwrap_or_default();
    assert!(audit.contains("finalize_settings_adoption"), "{audit}");
}

/// Not executed (the previous root is still live): nothing is adopted.
#[tokio::test]
async fn a_batch_that_has_not_run_adopts_nothing() {
    let w = world(true).await;
    let snap = settings(&w, false);
    let b = binding(&w, Some(snap), true).await;
    write_pointer(&w, &b);
    *w.live.lock().unwrap() = b.previous.as_ref().unwrap().root;
    assert!(w.svc.finalize_reviewed_root_update("demo").await.is_err());
    assert!(
        crate::gas_top_up::load_scoped(&w.state, "mainnet", Some(safe()))
            .unwrap()
            .confirmed
            .is_none()
    );
    assert_eq!(
        read_ledger(&w.state, safe(), Kind::GasTopUp, "eth").unwrap(),
        None
    );
    assert_eq!(
        w.svc
            .settings_approval(Kind::GasTopUp, "mainnet", Some("demo"), Some(safe()))["state"],
        "in_waiting_batch"
    );
}

/// A binding without a settings snapshot finalizes by the old path, byte for byte, with no adoption.
#[tokio::test]
async fn a_legacy_binding_finalizes_as_before() {
    let w = world(true).await;
    let _ = settings(&w, false);
    let b = binding(&w, None, true).await;
    write_pointer(&w, &b);
    *w.live.lock().unwrap() = w.next.root();
    let answer = body(&w.svc.finalize_reviewed_root_update("demo").await.unwrap());
    assert_eq!(answer["finalization"]["finalized"], true);
    assert_eq!(answer["settings_adoption"][0]["outcome"], "legacy_binding");
    assert!(answer["owner_settings_summary"].is_null());
    let written = std::fs::read(binding_path(&w.state, "demo")).unwrap();
    let mut expected = b.clone();
    expected.finalized = true;
    assert_eq!(written, serde_json::to_vec(&expected).unwrap());
    let keys = serde_json::from_slice::<serde_json::Value>(&written).unwrap();
    assert!(keys.get("settings").is_none());
}

/// The discarded first setup ran: it adopts its own snapshot, only for the kinds whose draft
/// is unchanged, and says what is still waiting.
#[tokio::test]
async fn a_discarded_setup_that_ran_adopts_only_its_unchanged_kinds() {
    let w = world(false).await;
    let snap = settings(&w, true);
    let b = binding(&w, Some(snap), false).await;
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    let discarded = discard::discarded_dir(&w.state, "demo");
    std::fs::create_dir_all(&discarded).unwrap();
    std::fs::write(
        discarded.join(format!("{digest:x}.binding.json")),
        serde_json::to_vec(&b).unwrap(),
    )
    .unwrap();
    // Re-chosen after the discard: gas moved on, transfers did not.
    let mut newer = crate::gas_top_up::defaults("mainnet").unwrap();
    newer.operator_amount = "0.009".into();
    crate::gas_top_up::save_scoped(&w.state, "mainnet", newer, Some(safe())).unwrap();
    *w.live.lock().unwrap() = w.next.root();
    let cfg = w.svc.machine_cfg("demo").unwrap();
    let done = w
        .svc
        .finish_from_discarded_setup("demo", &cfg, Some(w.next.root()), None)
        .await
        .unwrap()
        .expect("the discarded batch ran");
    let answer = body(&done);
    let outcomes: Vec<_> = answer["settings_adoption"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["kind"].as_str().unwrap().to_string(),
                r["outcome"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        outcomes,
        vec![
            ("gas_top_up".to_string(), "draft_changed_since".to_string()),
            ("token_transfers".to_string(), "adopted".to_string()),
        ]
    );
    assert_eq!(
        answer["owner_summary"],
        format!(
            "{} {}",
            discard::EARLIER_SETUP_RAN,
            crate::settings_consent::CHANGES_AFTER_THAT
        )
    );
    assert!(
        crate::erc20_allowlist::require_confirmed(
            &crate::erc20_allowlist::load_scoped(&w.state, "mainnet", Some(safe())).unwrap(),
            "mainnet"
        )
        .is_ok()
    );
}

/// The headless presentation and the waiting read take the words from the
/// saved review of that exact batch.
#[tokio::test]
async fn the_headless_presentation_carries_the_saved_settings_words() {
    let w = world(true).await;
    let snap = settings(&w, false);
    let b = binding(&w, Some(snap.clone()), true).await;
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    assert!(w.svc.presented_settings("demo", digest).is_null());
    let saved = SavedArtifact {
        binding: b.clone(),
        body: serde_json::json!({"settings_review": snap.review()}).to_string(),
        tx_builder_json: "{}".into(),
    };
    let path = artifact_path(&w.state, "demo", digest);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let text = w.svc.presented_settings("demo", digest);
    assert_eq!(text["heading"], crate::settings_consent::HEADING);
    assert!(
        text["lead"]
            .as_str()
            .unwrap()
            .contains("a Safe smart wallet that you control")
    );
    write_pointer(&w, &b);
    let (waiting, hash) = w.svc.waiting_settings("demo").unwrap();
    assert_eq!((waiting.digest, hash), (snap.digest, Some(digest)));
    assert_eq!(
        w.svc
            .bound_settings_review("demo", &serde_json::json!({"safe_tx_hash": digest}))["digest"],
        serde_json::json!(snap.digest)
    );
    assert!(
        w.svc
            .bound_settings_review("demo", &serde_json::json!({"safe_tx_hash": B256::ZERO}))
            .is_null()
    );
    let _ = AdoptOutcome::Adopted;
}

/// The checkout route finalizes its frozen root binding through the same
/// step, from its own activation record, and adopts the same way.
#[tokio::test]
async fn a_checkout_root_binding_adopts_through_the_same_finalize() {
    let w = world(true).await;
    let snap = settings(&w, false);
    let b = binding(&w, Some(snap), true).await;
    let path = w.state.join("checkout-activations").join("frozen.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec(&b).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    *w.live.lock().unwrap() = w.next.root();
    let done = w
        .svc
        .finalize_bound_root_at("demo", bytes, path)
        .await
        .unwrap()
        .expect("the checkout ran");
    let answer = body(&done);
    assert_eq!(answer["finalization"]["finalized"], true);
    assert_eq!(answer["settings_adoption"][0]["outcome"], "adopted");
}

/// The owner approved, and a network read fails while setup is being finished: each read says it
/// can be read again, and nothing is concluded or changed. With the network back, it finishes.
#[tokio::test]
async fn a_read_that_fails_while_finishing_says_to_read_again() {
    let w = world(false).await;
    let refused = Arc::new(Mutex::new(String::new()));
    let url = chain_refusing(w.live.clone(), refused.clone(), Default::default()).await;
    let mut settings = w.svc.settings();
    settings
        .rpc_urls
        .insert("mainnet".into(), crate::settings::Endpoints::One(url));
    std::fs::write(settings.config_path(), toml::to_string(&settings).unwrap()).unwrap();
    let svc = Service::new(settings).await.unwrap();
    let b = binding(&w, None, false).await;
    write_pointer(&w, &b);
    *w.live.lock().unwrap() = w.next.root();
    let bytes = serde_json::to_vec(&b).unwrap();
    let config = std::fs::read(svc.settings().config_path()).unwrap();
    for read in [
        "eth_chainId".to_string(),
        selector("allowedInstrRoot()"),
        selector("isModuleEnabled(address)"),
        selector("isOperator(address)"),
    ] {
        *refused.lock().unwrap() = read.clone();
        let e = svc
            .finalize_bound_root("demo", bytes.clone())
            .await
            .unwrap_err();
        let data = e.data.clone().unwrap_or_default();
        assert_eq!(data["code"], "review_outcome_unknown", "{read}: {e:?}");
        assert_eq!(data["retry"], true, "{read}: {e:?}");
        assert!(e.message.contains("Read this review again"), "{e:?}");
        assert_eq!(
            std::fs::read(svc.settings().config_path()).unwrap(),
            config,
            "{read}: nothing changed"
        );
    }
    refused.lock().unwrap().clear();
    let done = svc.finalize_bound_root("demo", bytes).await.unwrap();
    assert_eq!(
        body(&done.expect("finished"))["finalization"]["finalized"],
        true
    );
}

/// Re-running quick setup after the batch exists answers `review_exists`; the corridor built
/// from that error data still carries the saved settings words, and `next` relays them first.
#[tokio::test]
async fn a_resumed_quick_setup_still_relays_the_saved_settings() {
    use super::super::super::queue_route::{
        SETTINGS_FIRST, owner_batch_settings, with_settings_first,
    };
    let w = world(true).await;
    let snap = settings(&w, false);
    let b = binding(&w, Some(snap.clone()), true).await;
    let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    let id = super::super::ReviewedBatchStatusArgs {
        safe: "demo".into(),
        expected_safe: safe(),
        expected_chain_id: 1,
        safe_tx_hash: digest,
    };
    let tx = serde_json::json!({"chainId": "1", "transactions": [{"to": MODULE, "value": "0", "data": "0x01"}]});
    let saved = SavedArtifact {
        binding: b,
        body: serde_json::json!({
            "reviewed_batch": {"safe": "demo", "expected_safe": safe(), "expected_chain_id": 1, "safe_tx_hash": digest},
            "tx_builder_json": tx,
            "settings_review": snap.review(),
            "primary_action": {"label": "Review and execute setup"},
        })
        .to_string(),
        tx_builder_json: serde_json::to_string(&tx).unwrap(),
    };
    let data = super::super::review_exists_data(&saved, &id);
    assert_eq!(data["code"], "review_exists");
    assert!(
        !data["tx_builder_json"].is_null(),
        "the saved artifact validated: {data}"
    );
    let refusal = McpError::invalid_params("This exact review already exists", Some(data));
    let corridor = serde_json::json!({
        "generated": super::super::super::write_tools::generated_from_error(&refusal),
    });
    assert!(super::super::super::write_tools::owner_batch_ready(
        &corridor
    ));
    let text = owner_batch_settings(&corridor);
    assert_eq!(text, snap.review()["owner_text"]);
    let next = with_settings_first("Paste the Safe app link.".into(), &text);
    assert!(next.starts_with(SETTINGS_FIRST));
}

/// A failed adoption on the unchanged-root path is audited.
#[tokio::test]
async fn an_unchanged_root_audits_settings_it_could_not_adopt() {
    let w = world(true).await;
    let rows = vec![crate::settings_consent::AdoptionRow {
        kind: Some(Kind::GasTopUp),
        revision: Some("0xr".into()),
        outcome: AdoptOutcome::AdoptFailed,
        ledger_write_failed: false,
    }];
    w.svc
        .audit_unadopted_settings("compose_root", "demo", &rows, w.next.root());
    let audit = std::fs::read_to_string(w.state.join("audit.jsonl")).unwrap_or_default();
    assert!(
        audit.contains("compose_root") && audit.contains("adopt_failed"),
        "{audit}"
    );
}

/// finalize_root_update's optional safe_tx_hash (#76): the saved update's hash passes, any
/// other is refused before anything runs, and with no saved update it is not checked.
#[tokio::test]
async fn finalize_checks_a_given_safe_tx_hash_against_the_saved_update() {
    let w = world(true).await;
    let snap = settings(&w, false);
    use super::super::check_saved_update_hash as check;
    check(&w.state, "demo", B256::repeat_byte(3)).unwrap();
    let b = binding(&w, Some(snap), true).await;
    write_pointer(&w, &b);
    let saved = crate::onboard::batch_show::digest(&b.preimage).unwrap();
    check(&w.state, "demo", saved).unwrap();
    let e = check(&w.state, "demo", B256::repeat_byte(3)).unwrap_err();
    assert!(e.message.contains(&saved.to_string()), "{e:?}");
    assert!(e.message.contains("with safe only"), "{e:?}");
    let args: super::super::FinalizeRootUpdateArgs =
        serde_json::from_value(serde_json::json!({"safe": "demo", "safe_tx_hash": saved})).unwrap();
    assert_eq!(args.safe_tx_hash, Some(saved));
    assert!(
        serde_json::from_value::<super::super::FinalizeRootUpdateArgs>(
            serde_json::json!({"safe": "demo", "nonce": 1})
        )
        .is_err()
    );
}
