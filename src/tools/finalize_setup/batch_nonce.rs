//! The Safe nonce a reviewed owner batch is bound to, shown next to its `safe_tx_hash`.
use crate::tools::Service;

impl Service {
    /// The nonce of the reviewed batch `reviewed_batch` names (the
    /// `{safe, expected_safe, expected_chain_id, safe_tx_hash}` identity),
    /// read from the binding saved for it. `None` when there is no reviewed
    /// batch, or the saved binding is for another digest.
    pub(crate) fn reviewed_safe_nonce(
        &self,
        machine: &str,
        reviewed_batch: &serde_json::Value,
    ) -> Option<u64> {
        let digest: alloy::primitives::B256 =
            serde_json::from_value(reviewed_batch.get("safe_tx_hash")?.clone()).ok()?;
        let bytes =
            std::fs::read(super::binding_path(&self.settings().state_dir(), machine)).ok()?;
        let b: super::Binding = serde_json::from_slice(&bytes).ok()?;
        (crate::onboard::batch_show::digest(&b.preimage).ok()? == digest)
            .then_some(b.preimage.nonce)
    }
}

/// The run_quick_setup handoff's nonce: the prepared batch's, or null when
/// this run has no owner batch.
pub(crate) fn handoff_safe_nonce(corridor: &serde_json::Value) -> serde_json::Value {
    if crate::tools::write_tools::owner_batch_ready(corridor) {
        corridor["generated"]["result"]["safe_nonce"].clone()
    } else {
        serde_json::Value::Null
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    /// The nonce is read from the saved binding of exactly this digest.
    #[tokio::test]
    async fn the_reviewed_nonce_comes_from_the_binding_of_this_digest() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service_with(dir.path(), |_| {}).await;
        let b = super::super::tests::binding_for_tests();
        let digest = crate::onboard::batch_show::digest(&b.preimage).unwrap();
        let id = json!({"safe": "demo", "safe_tx_hash": digest});
        assert_eq!(svc.reviewed_safe_nonce("demo", &id), None, "no binding yet");
        crate::perms::write_private(
            &super::super::binding_path(&svc.settings().state_dir(), "demo"),
            &serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        assert_eq!(svc.reviewed_safe_nonce("demo", &id), Some(2));
        let other = json!({"safe_tx_hash": alloy::primitives::B256::repeat_byte(7)});
        assert_eq!(svc.reviewed_safe_nonce("demo", &other), None);
        assert_eq!(
            svc.reviewed_safe_nonce("demo", &serde_json::Value::Null),
            None
        );
    }

    /// The quick-setup handoff carries the batch's nonce only when a batch was prepared.
    #[test]
    fn the_handoff_names_the_nonce_only_with_a_batch() {
        let ready = json!({"generated": {"ok": true, "result": {
            "tx_builder_json": {"transactions": []}, "safe_nonce": 2}}});
        assert_eq!(super::handoff_safe_nonce(&ready), json!(2));
        let none = json!({"generated": {"ok": true, "result": {"tx_builder_json": null}}});
        assert!(super::handoff_safe_nonce(&none).is_null());
    }
}
