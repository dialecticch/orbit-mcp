//! Bridge claims from any Orbit process that may act, and where each in-flight
//! transfer is, in plain words. The role decision lives in
//! [`crate::bridges::claim_pass`]; this file wires it to a Service.

use super::Service;
use crate::bridges::claim_pass::{self, PassOutcome};
use crate::single_instance::HolderKind;

impl Service {
    /// One bounded bridge pass (settle, refund, time out, and claim a ready
    /// CCTP transfer), run only when no other Orbit acts for this state
    /// directory. It is the pass the acting poller runs, with the same operator
    /// claimer.
    pub async fn claim_in_flight_once(&self, kind: HolderKind) -> PassOutcome {
        let already_acting = self
            .inner
            .lock_role
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(crate::single_instance::Role::is_acting);
        let store = self.inner.indexer.clone();
        let settings = self.settings();
        let providers = self.providers();
        #[cfg(feature = "write")]
        let wallet = self.signer_state().wallet;
        let pass_store = store.clone();
        claim_pass::run_once(
            &self.state_dir(),
            kind,
            &store,
            already_acting,
            || async move {
                crate::bridges::resolve::poll_pending(
                    &pass_store,
                    &providers,
                    &settings,
                    #[cfg(feature = "write")]
                    wallet.as_ref(),
                    #[cfg(not(feature = "write"))]
                    None,
                    chrono::Utc::now().timestamp(),
                )
                .await;
            },
        )
        .await
    }

    /// The owner page's own bridge passes, for the life of the process, at the
    /// background pace (`set_rpc_usage_mode` / `poll_interval_s`, read again
    /// before every wait).
    pub fn spawn_bridge_claim_watch(&self, kind: HolderKind) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        claim_pass::mark_claim_watch();
        let svc = self.clone();
        handle.spawn(async move {
            loop {
                let outcome = svc.claim_in_flight_once(kind).await;
                tracing::debug!(?outcome, "owner page bridge pass");
                let settings = svc.settings();
                let mode = crate::rpc_usage::effective_mode(
                    &svc.inner
                        .indexer
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    settings.mcp.rpc_usage_mode,
                );
                let wait = crate::rpc_usage::background_interval_s(
                    settings.mcp.poll_interval_set,
                    settings.mcp.poll_interval_s,
                    mode,
                );
                tokio::time::sleep(std::time::Duration::from_secs(wait.max(1))).await;
            }
        });
    }

    /// Whether this process could sign a claim at all.
    fn can_sign_claims(&self) -> bool {
        #[cfg(feature = "write")]
        {
            self.signer_state().wallet.is_some()
        }
        #[cfg(not(feature = "write"))]
        {
            false
        }
    }

    /// `health_check.reliability.bridge_transfers`: every transfer still on
    /// its way, with a plain state, why it waits, and who claims it. Ledger
    /// only, no chain read.
    pub(crate) fn bridge_transfers_report(&self) -> Vec<serde_json::Value> {
        let pending = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .pending_operations()
            .unwrap_or_default();
        let acting_here = self
            .inner
            .lock_role
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(crate::single_instance::Role::is_acting);
        let state_dir = self.state_dir();
        let holder = crate::single_instance::acting_holder(&state_dir);
        let who = claim_pass::claimer(&claim_pass::ClaimerFacts {
            acting_here,
            watch_here: claim_pass::runs_claim_watch(),
            other_acting: holder.as_ref().map(|h| h.kind),
            owner_page_elsewhere: crate::single_instance::endpoint_holder_kind(&state_dir)
                == Some(HolderKind::OwnerServe),
            can_sign: self.can_sign_claims(),
        });
        let now = chrono::Utc::now().timestamp();
        let last = claim_pass::last().map(|(at, o)| {
            serde_json::json!({
                "at_unix": at,
                "outcome": match o {
                    PassOutcome::NothingInFlight => "nothing_in_flight",
                    PassOutcome::ThisProcessActs => "left_to_this_orbit",
                    PassOutcome::OtherProcessActs { .. } => "left_to_other_orbit",
                    PassOutcome::Ran => "checked",
                    PassOutcome::TimedOut => "checked_partly",
                    PassOutcome::Failed => "check_failed",
                },
            })
        });
        pending
            .iter()
            .filter(|op| op.kind == "bridge")
            .filter_map(|op| {
                let p = crate::bridges::recovery::canonical(op)?;
                let state = claim_pass::plain_state(&p, op.reason.as_deref(), now);
                let waits_for_claim = matches!(state.code, "ready_to_claim" | "on_its_way")
                    && p.bridge == crate::bridges::BridgeKind::CctpV2.label();
                let mut v = serde_json::json!({
                    "op_id": op.id,
                    "safe": op.machine,
                    "from": p.source_chain,
                    "to": p.dest_chain,
                    "state": state.code,
                    "words": state.words,
                    "why": state.why,
                });
                if let Some(hold) = state.hold {
                    v["held_by"] = serde_json::json!(match hold {
                        claim_pass::Hold::Network => "network_check",
                        claim_pass::Hold::Retrying => "retrying",
                        claim_pass::Hold::NeedsGas => "needs_gas",
                        claim_pass::Hold::NeedsCheck => "needs_check",
                    });
                }
                if waits_for_claim {
                    v["claimed_by"] = serde_json::json!(who.code);
                    v["claimed_by_words"] = serde_json::json!(who.words);
                    if let Some(next) = who.next {
                        v["next"] = serde_json::json!(next);
                    }
                }
                if let Some(last) = &last {
                    v["last_check_here"] = last.clone();
                }
                Some(v)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn svc(dir: &std::path::Path) -> Service {
        let toml = format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "http://127.0.0.1:1"
"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
        );
        let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
        settings.state_dir = Some(dir.to_path_buf());
        settings.owner.token_file = dir.join("owner-token");
        settings.config_path = Some(dir.join("config.toml"));
        Service::new_cli(settings).await.unwrap()
    }

    /// A one-shot service runs the real bridge pass for an in-flight transfer,
    /// gives the role back, and health says where it is and who claims it.
    #[tokio::test]
    async fn a_one_shot_service_runs_the_real_pass_and_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let s = svc(dir.path()).await;
        s.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::bridges::claim_pass::tests::cctp_row("op-159"))
            .unwrap();
        let out = s.claim_in_flight_once(HolderKind::Cli).await;
        assert_eq!(out, PassOutcome::Ran);
        assert!(!dir.path().join("kit.lock").exists(), "role given back");
        let rows = s.bridge_transfers_report();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["state"], "on_its_way");
        // This fixture has no operator key.
        assert_eq!(rows[0]["claimed_by"], "cannot_claim");
        assert!(rows[0]["next"].is_string());
    }

    /// With another live Orbit acting, a one-shot runs nothing.
    #[tokio::test]
    async fn a_one_shot_beside_an_acting_orbit_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = svc(dir.path()).await;
        s.inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&crate::bridges::claim_pass::tests::cctp_row("op-159"))
            .unwrap();
        std::fs::write(dir.path().join("kit.lock"), "1").unwrap();
        let before = s
            .inner
            .indexer
            .lock()
            .unwrap()
            .get_operation("op-159")
            .unwrap();
        let out = s.claim_in_flight_once(HolderKind::Cli).await;
        assert_eq!(out, PassOutcome::OtherProcessActs { pid: 1 });
        let after = s
            .inner
            .indexer
            .lock()
            .unwrap()
            .get_operation("op-159")
            .unwrap();
        assert_eq!(
            before.map(|r| r.updated_unix),
            after.map(|r| r.updated_unix)
        );
    }
}
