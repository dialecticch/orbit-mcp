//! Setup and root-update batches go to the Safe app queue by default; the downloaded file is the fallback.
//!
//! Wording and glue around `propose_reviewed_digest`, which does the proposal. Nothing here signs.
//!
//! - After the propose-only key is approved, the waiting reviewed batch is proposed at once ([`Service::propose_after_registration`]).
//! - When registration fails, the exact saved file is handed over with where to open it ([`Service::registration_fallback`]).
//! - After proposing, `next` names the Safe app queue link, rebuilt per chain.
use super::Service;
use super::proposal_journal::Status;
use alloy::primitives::Address;
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};

/// The agent's `next` when an allowed fallback hands over the file.
pub(crate) const EXPORT_NEXT: &str = "Relay owner_summary. Safe's app queue cannot take this change right now, so the owner approves it from a file instead. The Safe app link is in primary_action (its url): paste it in chat, complete, as plain text, and attach tx_builder_json exactly as given. Nothing was queued, so it cannot go through twice.";

/// What the agent says first when the change carries settings. The Safe app
/// cannot show them in plain words; the agent's relay does.
pub(crate) const SETTINGS_FIRST: &str = "First show the user settings (its heading, lead and every row) word for word: approving this change in their Safe also approves those settings, with no separate confirmation.";

/// `next`, preceded by [`SETTINGS_FIRST`] when the change carries settings.
/// Idempotent: a `next` that already starts with it is returned unchanged.
pub(crate) fn with_settings_first(next: String, settings: &Value) -> String {
    if settings.is_null() || next.starts_with(SETTINGS_FIRST) {
        next
    } else {
        format!("{SETTINGS_FIRST} {next}")
    }
}

/// What the agent tells the owner once before they approve a setup: swaps may pay a fee that
/// follows their plan. It carries no figure; the swap preview shows the fee.
pub(crate) const SWAP_FEE_LINE: &str =
    "Swaps may pay a fee, depending on your Orbit plan. I show you the fee before each swap.";

/// The `next` lead that goes with [`SWAP_FEE_LINE`].
pub(crate) const SWAP_FEE_FIRST: &str = "Say swap_fee_line to the owner once, in the same message as the other facts and before they approve; add no figure (the swap preview shows the fee).";

/// [`SWAP_FEE_LINE`] the first time it is asked for this Safe, `Null` every time after: the
/// answer that first hands over a setup approval carries it, and later answers do not repeat it.
pub(crate) fn swap_fee_line_once(
    state_dir: &std::path::Path,
    chain_id: u64,
    safe: Address,
) -> Value {
    let said = state_dir
        .join("swap-fee-said")
        .join(format!("{chain_id}-{safe:x}"));
    if said.exists() {
        return Value::Null;
    }
    // Unrecorded, the line is simply said again; that is never worse than leaving it out.
    if let Some(dir) = said.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = crate::perms::write_private(&said, b"1");
    json!(SWAP_FEE_LINE)
}

/// `next`, preceded by [`SWAP_FEE_FIRST`] when the answer carries the line.
pub(crate) fn with_swap_fee(next: String, line: &Value) -> String {
    if line.is_null() {
        next
    } else {
        format!("{SWAP_FEE_FIRST} {next}")
    }
}

/// The settings `owner_text` of the owner batch a quick-setup run prepared
/// or found, wherever the corridor carries it. `Null` when there is none.
pub(crate) fn owner_batch_settings(corridor: &Value) -> Value {
    if !super::write_tools::owner_batch_ready(corridor) {
        return Value::Null;
    }
    corridor["generated"]["result"]
        .pointer("/settings_review/owner_text")
        .cloned()
        .unwrap_or(Value::Null)
}

/// The agent's `next` once the change is in the Safe app queue: the exact
/// link, to paste whole.
pub(crate) fn queue_next(queue: Option<&str>) -> String {
    match queue {
        Some(url) => format!(
            "Tell the user their change is waiting in their Safe app queue and paste this exact link in chat, complete, as plain text: {url} They open it, review the change and approve it there. Check execution with get_reviewed_batch_status; do not propose it again."
        ),
        None => "Tell the user their change is waiting in their Safe app queue at app.safe.global; this network has no direct link. Check execution with get_reviewed_batch_status; do not propose it again.".into(),
    }
}

/// Where the owner approves a proposed change.
pub(crate) fn queue_action(queue: Option<&str>) -> Value {
    json!({
        "label": "Open your Safe app queue",
        "url": queue,
        "navigation": "Open the link, find the waiting change, review it, then approve it.",
    })
}

/// Where the owner opens the file when the queue is not used. Rebuilt from
/// the chain profile, never read from a saved artifact.
pub(crate) fn export_action(chain: Option<&str>, safe: Address) -> Value {
    json!({
        "label": "Approve from a file",
        "url": chain.and_then(|c| crate::kit_chain::safe_builder_url(c, safe)),
        "navigation": "Open this Safe, choose New Transaction, then Transaction Builder, and import the attached file. Review the exact calls, then approve once.",
    })
}

/// Why registration fell back to the file, in owner words. Said only when
/// the proposal journal shows this change was never queued.
pub(crate) fn fallback_summary(refused: bool) -> &'static str {
    if refused {
        "Safe's service didn't accept the approval, so your setup comes as a file instead. Open your Safe app with the link, import the file, review it and approve it. Nothing was queued."
    } else {
        "Safe's service can't be reached right now, so your setup comes as a file instead. Open your Safe app with the link, import the file, review it and approve it. Nothing was queued; you can also approve Orbit again later to use your Safe app queue."
    }
}

/// Registration failed, but this change may already be in the Safe app
/// queue (an earlier proposal's outcome is unknown, or it was proposed): no
/// file, look in the queue first.
pub(crate) fn check_queue_summary(refused: bool) -> &'static str {
    if refused {
        "Safe's service didn't accept the approval. Your setup may already be waiting in your Safe app queue, so check there first with the link before doing anything else."
    } else {
        "Safe's service can't be reached right now. Your setup may already be waiting in your Safe app queue, so check there first with the link before doing anything else."
    }
}

/// The agent's `next` when the change may already be queued.
pub(crate) const CHECK_QUEUE_NEXT: &str = "Relay owner_summary. An earlier proposal of this exact change may already be in the Safe app queue, so no file is offered: a file could make the owner approve it twice. Paste the queue link from primary_action (its url) in chat, complete, as plain text. Then check with get_reviewed_batch_status or propose_reviewed_batch, which looks the change up before sending anything.";

/// The run tried the queue and Safe's service does not list Orbit's
/// propose-only key for this Safe yet: the owner's one approval is due.
pub(crate) fn needs_proposer_approval(corridor: &Value) -> bool {
    corridor["batch"]["result"]["reason_code"] == "proposer_missing"
}

/// The run's `next` while that approval is due, when the approval could be
/// shown. `None` keeps the run's own `next` (which still hands over the file).
pub(crate) fn approval_next(approval: &Value) -> Option<String> {
    approval["signing_link"].as_str()?;
    Some(format!(
        "{} The setup batch is ready, and on this route the owner's one step before approving it is to approve Orbit's proposal key once: relay proposer_approval.tell_the_user, which carries the signing link. When they paste the signature back, call submit_proposer_signature {{ presentation_id, signature }} with proposer_approval.presentation_id; Orbit then puts the setup in their Safe app queue and answers with the queue link. Do not hand over tx_builder_json unless that answer says the file is the fallback.",
        crate::signing_page::PASTE_RULE
    ))
}

/// A direct proposal that answers `proposer_missing` carries the owner's one
/// proposal-key approval, so the next step is the signing link, not the file.
/// Any other answer, or an approval that could not be shown, is returned unchanged.
pub(crate) fn with_proposer_approval(mut answer: Value, approval: Value) -> Value {
    if answer["reason_code"] != "proposer_missing" {
        return answer;
    }
    let Some(next) = approval_next(&approval) else {
        return answer;
    };
    answer["next"] = json!(with_settings_first(next, &answer["settings"]));
    answer["proposer_approval"] = approval;
    answer
}

/// The run proposed the batch: the queue link and the `next` that names it.
pub(crate) fn proposed_handoff(corridor: &Value) -> Option<(Value, String)> {
    let result = &corridor["batch"]["result"];
    if result["outcome"] != "proposed" {
        return None;
    }
    Some((
        result["primary_action"].clone(),
        result["next"].as_str()?.to_owned(),
    ))
}

/// The next step after a proposal-key approval when nothing went to the Safe
/// app queue. `retry_current` only when the current reviewed change exists and
/// only the sending failed: an older or already active change is never offered.
pub(crate) fn registered_next(on_export: bool, retry_current: bool) -> &'static str {
    match (on_export, retry_current) {
        (true, true) => {
            "Call use_safe_service_for_setup for this chain, then propose_reviewed_batch with the reviewed safe_tx_hash."
        }
        (true, false) => {
            "Call use_safe_service_for_setup for this chain, then run_quick_setup to continue setup."
        }
        (false, true) => {
            "propose_reviewed_batch with the reviewed safe_tx_hash, or run_quick_setup to continue setup."
        }
        (false, false) => "run_quick_setup to continue setup.",
    }
}

fn answer(r: &rmcp::model::CallToolResult) -> Value {
    r.content
        .iter()
        .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
        .unwrap_or(Value::Null)
}

impl Service {
    /// After an owner's proposal-key approval is registered: a setup still on
    /// owner export follows it to the Safe app queue, as
    /// `use_safe_service_for_setup` would record. Only on a network with
    /// Safe's service and only from owner export; a failure leaves the file
    /// route as it was (logged, never an error for the owner).
    pub(crate) async fn follow_registration_to_safe_service(
        &self,
        settings: &crate::settings::Settings,
        chain: &str,
        machine: &str,
    ) {
        use crate::onboard::setup_plan::{self, ProposalTransport};
        let Some(network) = crate::kit_chain::network_by_key(chain) else {
            return;
        };
        if network.tx_service_slug.is_none() {
            return;
        }
        let _setup_guard = crate::onboard::setup_scope::MUTATION.lock().await;
        let state = settings.state_dir();
        let on_export = setup_plan::resolve(&state, network.key)
            .ok()
            .flatten()
            .is_some_and(|p| p.proposal_transport == ProposalTransport::OwnerExport);
        if !on_export {
            return;
        }
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        if let Err(e) = setup_plan::use_safe_service_with_selection(&state, network.key, machine) {
            tracing::warn!(error = %crate::redact::scrub(&e), "setup stays on owner export after the proposal key approval");
        }
    }

    /// Safe's service lists the Safe's propose-only key, approved by a current owner: just
    /// accepted (`delegator` is who signed), or already held when the approval was about to be
    /// asked for (`delegator` `None`: copied over from the Transaction Service, or given earlier).
    /// Records it, follows a setup on owner export to the Safe app queue, and sends a waiting
    /// reviewed batch there.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn proposer_registered(
        &self,
        settings: &crate::settings::Settings,
        machine: &str,
        chain: &str,
        chain_id: u64,
        safe: Address,
        delegate: Address,
        delegator: Option<Address>,
    ) -> rmcp::model::CallToolResult {
        let store =
            crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
        let _ = store.put(&crate::onboard::quick_setup::Receipt {
            state: crate::onboard::quick_setup::QuickSetupState::ProposerSet,
            chain: chain.to_owned(),
            predicted: Some(delegate),
            actual: Some(delegate),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        });
        // From here on Orbit proposes with this key.
        if let Err(e) = crate::onboard::proposer_key::mark_approved(
            &settings.state_dir(),
            chain_id,
            safe,
            delegate,
        ) {
            tracing::warn!(error = %crate::redact::scrub(&e), "the proposal key approval could not be recorded");
        }
        // An owner who approves the proposal key while this setup is on owner export has
        // chosen the Safe app queue; the plan follows the approval (what
        // use_safe_service_for_setup records) and package selection is kept.
        self.follow_registration_to_safe_service(settings, chain, machine)
            .await;
        // The approval rides the setup-batch stop. A reviewed batch already waiting goes
        // to the Safe app queue now, so the owner's next move is the queue link.
        let proposal = self.propose_after_registration(machine).await;
        let already = delegator.is_none();
        let delegator = delegator
            .map(|d| json!(d.to_checksum(None)))
            .unwrap_or(Value::Null);
        let value = if proposal["outcome"] == "proposed" {
            json!({
                "outcome": "registered",
                "already_approved": already,
                "safe": safe.to_checksum(None),
                "delegate": delegate.to_checksum(None),
                "delegator": delegator,
                "proposal": proposal,
                "primary_action": proposal["primary_action"],
                "owner_summary": proposal["owner_summary"],
                "next": proposal["next"],
            })
        } else {
            json!({
                "proposal": proposal,
                "outcome": "registered",
                "already_approved": already,
                "safe": safe.to_checksum(None),
                "delegate": delegate.to_checksum(None),
                "delegator": delegator,
                // Sending the reviewed change again is offered only when that
                // change is still the current one and only the sending failed;
                // otherwise setup continues from the change in progress.
                "next": registered_next(
                    crate::onboard::setup_plan::resolve(&settings.state_dir(), chain)
                        .ok()
                        .flatten()
                        .is_some_and(|p| p.proposal_transport == crate::onboard::setup_plan::ProposalTransport::OwnerExport),
                    proposal["outcome"] == "not_sent" && self.open_reviewed_digest(machine).is_some(),
                ),
                "owner_summary": "Orbit can now send changes to your Safe app. You still approve each one.",
            })
        };
        rmcp::model::CallToolResult::success(vec![rmcp::model::Content::text(
            serde_json::to_string(&value).unwrap_or_default(),
        )])
    }

    /// The proposer approval to show at the setup-batch stop: the signing
    /// link and presentation, from `present_proposer_registration` itself.
    pub(crate) async fn proposer_approval_block(&self, machine: &str) -> Value {
        match self
            .present_proposer_registration(Parameters(
                super::write_tools::PresentProposerRegistrationArgs {
                    machine: Some(machine.to_owned()),
                },
            ))
            .await
        {
            Ok(r) => answer(&r),
            Err(e) => json!({"error": crate::redact::scrub(&e.message)}),
        }
    }

    /// A direct proposal's answer, with the proposer approval added
    /// when the answer is `proposer_missing` ([`with_proposer_approval`]).
    pub(crate) async fn propose_with_approval(
        &self,
        machine: &str,
        proposed: Result<rmcp::model::CallToolResult, rmcp::ErrorData>,
    ) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        let proposed = proposed?;
        let value = answer(&proposed);
        if value["reason_code"] != "proposer_missing" {
            return Ok(proposed);
        }
        let approval = self.proposer_approval_block(machine).await;
        Ok(rmcp::model::CallToolResult::success(vec![
            rmcp::model::Content::text(super::json_pretty(&with_proposer_approval(
                value, approval,
            ))),
        ]))
    }

    /// Right after an owner approved the propose-only key: send the waiting
    /// reviewed batch to the Safe app queue, when the recorded route is the
    /// queue and a reviewed batch exists. `Null` when there is nothing to send.
    pub(crate) async fn propose_after_registration(&self, machine: &str) -> Value {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return Value::Null;
        };
        let queue_route =
            crate::onboard::setup_plan::resolve(&self.settings().state_dir(), &cfg.chain)
                .ok()
                .flatten()
                .is_some_and(|p| {
                    p.proposal_transport
                        == crate::onboard::setup_plan::ProposalTransport::SafeService
                });
        if !queue_route {
            return Value::Null;
        }
        let Some(digest) = self.open_reviewed_digest(machine) else {
            return Value::Null;
        };
        match self.propose_reviewed_digest(machine, digest).await {
            Ok(r) => answer(&r),
            Err(e) => json!({"outcome": "not_sent", "error": crate::redact::scrub(&e.message)}),
        }
    }

    /// `submit_proposer_signature`'s answer when Safe's service refused the
    /// approval or could not be reached: the file fallback, not an error.
    /// `machine` is the configured Safe the approval was presented for, on
    /// its own network.
    pub(crate) fn registration_failed(
        &self,
        machine: &str,
        refused: bool,
        why: &str,
    ) -> rmcp::model::CallToolResult {
        let mut value = self.registration_fallback(machine, refused);
        value["outcome"] = json!(if refused {
            "registration_refused"
        } else {
            "registration_unreachable"
        });
        value["detail"] = json!(crate::redact::scrub(why));
        // A typed code, so the page can offer the Safe API key
        // field when the service limited the approval (rate or quota).
        if let Some(code) = crate::onboard::service_reads::service_fault_code(why) {
            value["code"] = json!(code);
        }
        rmcp::model::CallToolResult::success(vec![rmcp::model::Content::text(super::json_pretty(
            &value,
        ))])
    }

    /// Registration failed: hand over the exact saved file of the waiting
    /// reviewed batch and where to open it. Nothing is sent and the batch is
    /// not rebuilt. The file is offered only when the proposal journal shows
    /// this change was never queued: no attempt, or a refused one.
    pub(crate) fn registration_fallback(&self, machine: &str, refused: bool) -> Value {
        let target = self
            .open_reviewed_digest(machine)
            .and_then(|digest| self.reviewed_target(machine, digest).ok())
            .filter(|t| t.tx_builder_json.is_some());
        let never_queued = |t: &super::finalize_setup::ReviewedTarget| {
            super::proposal_journal::read_reviewed_attempt(
                &self.settings().state_dir(),
                &t.preimage,
                t.safe_tx_hash,
            )
            .is_ok_and(|a| a.is_none_or(|a| a.status == Status::Refused))
        };
        match target {
            Some(t) if !never_queued(&t) => {
                let queue = crate::kit_chain::safe_queue_url(&t.chain, t.safe);
                json!({
                    "route": "safe_service",
                    "owner_summary": check_queue_summary(refused),
                    "primary_action": queue_action(queue.as_deref()),
                    "reviewed_batch": {"safe_tx_hash": t.safe_tx_hash, "nonce": t.preimage.nonce},
                    "export_allowed": false,
                    "settings": t.settings,
                    "next": with_settings_first(CHECK_QUEUE_NEXT.into(), &t.settings),
                })
            }
            Some(t) => json!({
                "route": "owner_export",
                "owner_summary": fallback_summary(refused),
                "primary_action": export_action(Some(&t.chain), t.safe),
                "tx_builder_json": t.tx_builder_json,
                "reviewed_batch": {"safe_tx_hash": t.safe_tx_hash, "nonce": t.preimage.nonce},
                "settings": t.settings,
                "next": with_settings_first(EXPORT_NEXT.into(), &t.settings),
            }),
            None if self.waiting_update_withdrawn(machine) => json!({
                "route": "owner_export",
                "owner_summary": super::finalize_setup::withdraw::UPDATE_WITHDRAWN,
                "next": super::finalize_setup::withdraw::UPDATE_WITHDRAWN_NEXT,
            }),
            None => json!({
                "route": "owner_export",
                "owner_summary": fallback_summary(refused),
                "next": "No setup batch is prepared yet. Call use_owner_export_for_setup for this chain, then run_quick_setup: it hands over the file as primary_action and tx_builder_json.",
            }),
        }
    }
}

#[cfg(test)]
#[path = "queue_route_tests.rs"]
mod tests;
