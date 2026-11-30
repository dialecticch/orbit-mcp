//! One operation-bound, read-only bridge reconciliation pass.
use super::Service;
use crate::{indexer::store::OperationRow, settings::MachineConfig};
use alloy::primitives::{Address, B256, keccak256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RefreshBridgeArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    pub operation_id: String,
    /// Exact review returned with the operation by list_operations.
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub expected_revision: B256,
}

pub(crate) fn review(op: &OperationRow, cfg: &MachineConfig) -> Option<RefreshBridgeArgs> {
    let detail = crate::bridges::recovery::canonical(op)?;
    if op.kind != "bridge"
        || detail.bridge != crate::bridges::BridgeKind::CctpV2.label()
        || op.status != crate::reliability::status::PENDING
        || detail.state.is_terminal()
        || detail.source_chain != cfg.chain
        || cfg.safe.is_zero()
        || cfg.module.is_zero()
        || detail
            .cctp_route
            .as_ref()
            .is_some_and(|r| r.message_sender != Some(cfg.module))
    {
        return None;
    }
    Some(RefreshBridgeArgs {
        safe: op.machine.clone(),
        expected_safe: cfg.safe,
        expected_chain_id: crate::chain::chain_id_for(&cfg.chain)?,
        operation_id: op.id.clone(),
        expected_revision: revision(op, &detail, cfg)?,
    })
}

/// The review binds what a refresh would act on, never `updated_unix`,
/// `reason`, scan cursors or tracking notes, which the resolver re-saves.
pub(crate) fn revision(
    op: &OperationRow,
    d: &crate::bridges::PendingBridge,
    cfg: &MachineConfig,
) -> Option<B256> {
    let semantic = json!({
        "id": op.id, "machine": op.machine, "kind": op.kind, "status": op.status, "tx_hash": op.tx_hash,
        "state": d.state, "source_tx": d.source_tx, "sent_block": d.sent_block, "deposit_id": d.deposit_id,
        "attestation_status": d.attestation_status, "claim_tx": d.claim_tx, "received_tx": d.received_tx,
        "received_amount": d.received_amount, "chain": cfg.chain, "safe": cfg.safe, "module": cfg.module,
    });
    Some(keccak256(serde_json::to_vec(&semantic).ok()?))
}

pub(crate) fn operation(op: &OperationRow, cfg: &MachineConfig) -> Value {
    let mut value = serde_json::to_value(op).unwrap_or_else(|_| json!({}));
    value["disposition"] = json!(crate::reliability::disposition_for(
        &op.status,
        op.reason_code.as_deref(),
        op.remediation.as_deref()
    ));
    value["activity"] = crate::activity::describe(
        None,
        serde_json::from_str::<Value>(&op.detail_json).ok().as_ref(),
        op.tx_hash.as_deref(),
    );
    value["bridge_refresh"] = json!(review(op, cfg));
    redact_output(&mut value);
    value
}

/// Redact output strings only; the review digest continues to bind the raw stored row.
pub(crate) fn redact_output(value: &mut Value) {
    match value {
        Value::String(s) if s.contains("://") => {
            if let Ok(mut nested) = serde_json::from_str::<Value>(s) {
                redact_output(&mut nested);
                *s = nested.to_string();
            } else {
                *s = crate::redact::url(s);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_output),
        Value::Object(fields) => fields.values_mut().for_each(redact_output),
        _ => {}
    }
}

impl Service {
    pub(crate) async fn refresh_bridge(&self, args: RefreshBridgeArgs) -> Result<Value, String> {
        let settings = self.settings();
        let cfg = settings
            .machines
            .get(&args.safe)
            .ok_or("Configured Safe is unavailable")?;
        if cfg.safe != args.expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(args.expected_chain_id)
        {
            return Err("Safe identity changed; reload the operation before refreshing".into());
        }
        let op = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .get_operation(&args.operation_id)
            .map_err(|e| e.to_string())?
            .ok_or("Operation is unavailable")?;
        if op.machine != args.safe {
            return Err("Operation belongs to another Safe".into());
        }
        let checked = review(&op, cfg)
            .ok_or("Only a matching pending bridge can be refreshed; reload current status")?;
        if checked.expected_revision != args.expected_revision {
            return Err("Operation changed; reload its current refresh review".into());
        }
        let detail = crate::bridges::recovery::canonical(&op)
            .ok_or("Operation is not a canonical bridge record")?;
        let now = chrono::Utc::now().timestamp();
        // This resolver passes None for the CCTP claimer, in both startup and
        // manual reconciliation. It has no signer or transaction-submit path.
        let resolved = tokio::time::timeout(
            std::time::Duration::from_secs(75),
            crate::reliability::resolve_pending_with_events(&op, &self.providers(), &settings, now),
        )
        .await;
        let current_cfg = self.machine_cfg(&args.safe).map_err(|e| e.to_string())?;
        if current_cfg.safe != cfg.safe
            || current_cfg.module != cfg.module
            || current_cfg.chain != cfg.chain
        {
            return Err(
                "Safe configuration changed during refresh; observation was not applied".into(),
            );
        }
        let outcome = match resolved {
            Err(_) => "timed_out",
            Ok((None, _)) => "unchanged",
            Ok((Some((status, reason, updated_detail)), extra_events)) => {
                if crate::bridges::resolve::try_persist_bridge_resolution(
                    &self.inner.indexer,
                    &op,
                    Some(detail.state),
                    status,
                    reason,
                    updated_detail,
                    now,
                    &extra_events,
                )
                .map_err(|e| format!("Bridge refresh could not be persisted: {e}"))?
                {
                    "updated"
                } else {
                    "superseded"
                }
            }
        };
        let current = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .get_operation(&op.id)
            .map_err(|e| e.to_string())?
            .ok_or("Operation disappeared during refresh")?;
        Ok(
            json!({"outcome":outcome,"operation":operation(&current, &current_cfg),"network_action":"read_only",
            "message":match outcome {"timed_out"=>"Refresh timed out; saved progress is preserved. Settlement remains as recorded.","superseded"=>"A newer observation was recorded during refresh; it has been preserved.",_=>"Bridge status refreshed from available evidence. No claim or transfer was submitted."}}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridges::{BridgeState, resolve::try_persist_bridge_resolution},
        indexer::{EventRow, IndexerStore},
    };
    use std::sync::{Arc, Mutex};
    fn row(cfg: &MachineConfig) -> OperationRow {
        OperationRow {id:"bridge-test".into(),machine:"demo".into(),kind:"bridge".into(),status:"pending".into(),reason_code:None,reason:None,remediation:None,tx_hash:None,created_unix:1,updated_unix:1,
            detail_json:json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":cfg.chain,"dest_chain":"base","dest_chain_id":8453,"input_token":Address::repeat_byte(3),"output_token":Address::repeat_byte(4),"input_amount":"1000000","min_output_amount":"1000000","output_amount":"1000000","recipient":cfg.safe,"sent_unix":1,"state":"sent"}).to_string()}
    }
    #[test]
    fn output_redacts_rpc_credentials_without_changing_review_identity() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let mut op = row(&cfg);
        let diagnostic = "RPC unavailable https://rpc.example/v2/syntheticCredential1234567890";
        op.reason = Some(diagnostic.into());
        op.remediation = Some(diagnostic.into());
        let mut detail: Value = serde_json::from_str(&op.detail_json).unwrap();
        detail["reason"] = json!(diagnostic);
        op.detail_json = detail.to_string();
        let expected = review(&op, &cfg).unwrap();
        let value = operation(&op, &cfg);
        let text = value.to_string();
        assert!(!text.contains("syntheticCredential1234567890"));
        // A private host is not shown either.
        assert!(!text.contains("rpc.example"));
        assert!(text.contains("[endpoint]"));
        assert!(text.contains("RPC unavailable"));
        assert_eq!(value["bridge_refresh"], json!(expected));
        assert_eq!(value["machine"], op.machine);
        assert_eq!(value["id"], op.id);
        assert_eq!(value["status"], "pending");
        assert_eq!(
            value["bridge_refresh"]["expected_revision"],
            json!(expected.expected_revision)
        );
        assert!(op.reason.unwrap().contains("syntheticCredential"));
    }
    #[test]
    fn alert_insert_failure_rolls_back_progress_and_notified_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let store = Arc::new(Mutex::new(IndexerStore::open(&path).unwrap()));
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let original = row(&cfg);
        store.lock().unwrap().record_operation(&original).unwrap();
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_alert BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT, 'test alert storage failure'); END;").unwrap();
        let mut changed: crate::bridges::PendingBridge =
            serde_json::from_str(&original.detail_json).unwrap();
        changed.escalation_notified = true;
        changed.dest_scan_from = Some(200);
        let event = EventRow {
            machine: original.machine.clone(),
            block: 0,
            tx_hash: "alert".into(),
            log_index: 0,
            kind: "BridgeEscalated".into(),
            initiator: "system".into(),
            payload_json: "{}".into(),
            ts_unix: Some(2),
        };
        let error = try_persist_bridge_resolution(
            &store,
            &original,
            Some(BridgeState::Sent),
            "pending",
            None,
            Some(serde_json::to_string(&changed).unwrap()),
            2,
            &[event],
        )
        .unwrap_err();
        assert!(error.to_string().contains("test alert storage failure"));
        let saved = store
            .lock()
            .unwrap()
            .get_operation(&original.id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.detail_json, original.detail_json);
        assert_eq!(saved.updated_unix, original.updated_unix);
    }
    #[tokio::test]
    async fn refresh_rejects_wrong_scope_and_stale_review_and_preserves_unknown_without_send() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let cfg = svc.machine_cfg("demo").unwrap();
        let op = row(&cfg);
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&op)
            .unwrap();
        let args = review(&op, &cfg).unwrap();
        let mut wrong = args.clone();
        wrong.expected_safe = Address::repeat_byte(9);
        assert!(
            svc.refresh_bridge(wrong)
                .await
                .unwrap_err()
                .contains("identity")
        );
        let mut wrong = args.clone();
        wrong.expected_revision = B256::ZERO;
        assert!(
            svc.refresh_bridge(wrong)
                .await
                .unwrap_err()
                .contains("changed")
        );
        let value = svc.refresh_bridge(args.clone()).await.unwrap();
        assert_eq!(value["network_action"], "read_only");
        assert_eq!(value["operation"]["status"], "pending");
        let saved = svc
            .inner
            .indexer
            .lock()
            .unwrap()
            .get_operation(&op.id)
            .unwrap()
            .unwrap();
        let detail: crate::bridges::PendingBridge =
            serde_json::from_str(&saved.detail_json).unwrap();
        assert!(detail.claim_tx.is_none() && detail.received_tx.is_none());
        assert_eq!(saved.tx_hash, op.tx_hash);
        assert_eq!(
            svc.refresh_bridge(args).await.unwrap()["network_action"],
            "read_only",
            "a pass that learned nothing new leaves the review valid"
        );
    }
    #[test]
    fn the_revision_ignores_bookkeeping_and_tracks_meaning() {
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let op = row(&cfg);
        let base = review(&op, &cfg).unwrap().expected_revision;
        let mut churned = op.clone();
        churned.updated_unix = 99;
        churned.reason = Some("still waiting".into());
        let mut d: Value = serde_json::from_str(&churned.detail_json).unwrap();
        d["dest_scan_from"] = json!(7);
        d["dest_scanned_unix"] = json!(5);
        churned.detail_json = d.to_string();
        assert_eq!(
            review(&churned, &cfg).unwrap().expected_revision,
            base,
            "re-saves must not invalidate a review"
        );
        let mut moved = op.clone();
        let mut d: Value = serde_json::from_str(&moved.detail_json).unwrap();
        d["attestation_status"] = json!("complete");
        moved.detail_json = d.to_string();
        assert_ne!(review(&moved, &cfg).unwrap().expected_revision, base);
    }
    #[test]
    fn shared_persistence_refuses_stale_poll_and_manual_results_and_commits_alert_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let store = Arc::new(Mutex::new(IndexerStore::open(&path).unwrap()));
        let cfg =
            crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
                .clone();
        let original = row(&cfg);
        let mut progressed: crate::bridges::PendingBridge =
            serde_json::from_str(&original.detail_json).unwrap();
        progressed.dest_scan_from = Some(200);
        let mut settled = progressed.clone();
        settled.state = BridgeState::Credited;
        settled.received_tx = Some(format!("{}", B256::repeat_byte(9)));
        settled.received_amount = Some("1000000".into());
        let alert = EventRow {
            machine: "demo".into(),
            block: 0,
            tx_hash: "alert:bridge-test".into(),
            log_index: 0,
            kind: "BridgeEscalated".into(),
            initiator: "system".into(),
            payload_json: "{}".into(),
            ts_unix: Some(2),
        };
        for settlement_first in [true, false] {
            store.lock().unwrap().record_operation(&original).unwrap();
            let (first, status) = if settlement_first {
                (&settled, "executed")
            } else {
                (&progressed, "pending")
            };
            assert!(
                try_persist_bridge_resolution(
                    &store,
                    &original,
                    Some(BridgeState::Sent),
                    status,
                    None,
                    Some(serde_json::to_string(first).unwrap()),
                    2,
                    std::slice::from_ref(&alert)
                )
                .unwrap()
            );
            // A second DB connection represents a poller/process holding the old row.
            let other = Arc::new(Mutex::new(IndexerStore::open(&path).unwrap()));
            assert!(
                !try_persist_bridge_resolution(
                    &other,
                    &original,
                    Some(BridgeState::Sent),
                    if settlement_first {
                        "pending"
                    } else {
                        "executed"
                    },
                    None,
                    Some(
                        serde_json::to_string(if settlement_first {
                            &progressed
                        } else {
                            &settled
                        })
                        .unwrap()
                    ),
                    3,
                    std::slice::from_ref(&alert)
                )
                .unwrap()
            );
            let current = store
                .lock()
                .unwrap()
                .get_operation(&original.id)
                .unwrap()
                .unwrap();
            assert_eq!(current.status, status);
            let events = store
                .lock()
                .unwrap()
                .events_between("demo", 0, u64::MAX, 100)
                .unwrap();
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e.kind == "BridgeEscalated")
                    .count(),
                1
            );
        }
    }
}
