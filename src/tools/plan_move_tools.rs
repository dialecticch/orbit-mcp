//! Moves a Safe to its next plan's layers (or the new layout) from chat. The move changes what the
//! Safe pays for, so it needs a current Safe owner's signature over the move's binding, via a sign
//! link. Each layer is installed (a plan that doesn't cover one is refused) and all are staged as
//! one permissions change. Moving to a smaller plan isn't available.
use super::owner_chat_steps::{OwnerAnswer, OwnerSignedStep, refusal};
use super::{InstallPackageArgs, Service, json_pretty};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanLayoutArgs {
    /// The Safe, as named in Orbit.
    pub safe: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresentPlanMoveArgs {
    /// The Safe, as named in Orbit.
    pub safe: String,
    /// "upgrade" (the next plan's parts) or "layout" (the new layout beside
    /// old packages), as get_plan_layout offers them.
    pub r#move: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitPlanMoveArgs {
    /// The Safe, as named in Orbit (the same as presented).
    pub safe: String,
    /// The move presented: "upgrade" or "layout".
    pub r#move: String,
    /// The `confirm` reference present_plan_move_for_signing returned.
    pub confirm: String,
    /// The signature the owner pasted back, as given.
    pub signature: String,
    /// The owner wallet that signed, when the owner says which.
    #[serde(default)]
    pub signer_address: Option<String>,
}

/// What a move adds, from the plan layout.
pub(crate) fn move_adds(layout: &Value, which: &str) -> Result<Vec<Value>, String> {
    let key = match which {
        "upgrade" => "upgrade",
        "layout" => "layout_move",
        "downgrade" | "smaller" => return Err(crate::onboard::layers::SMALLER_PLAN_NOT_YET.into()),
        _ => return Err("Choose upgrade or layout, as get_plan_layout offers them.".into()),
    };
    let adds = layout[key]["adds"].as_array().cloned().unwrap_or_default();
    if adds.is_empty() {
        return Err("There is nothing to add for this Safe right now.".into());
    }
    Ok(adds)
}

/// The class-A step a move is: one Safe, the move and exactly the packages
/// it adds are bound into what the owner signs.
pub(crate) fn plan_move_step(
    machine: &str,
    which: &str,
    layout: &Value,
    adds: &[Value],
) -> OwnerSignedStep {
    let ids: Vec<&str> = adds
        .iter()
        .filter_map(|a| a["package_id"].as_str())
        .collect();
    // Review R5: names reach the signed text only through the shared check (`owner_text`).
    let names: Vec<String> = adds
        .iter()
        .map(|a| {
            a["name"]
                .as_str()
                .and_then(|n| crate::owner_text::shown_text(n, 120))
                .map(str::to_string)
                .unwrap_or_else(|| {
                    crate::owner_text::signed_name(a["package_id"].as_str().unwrap_or("a package"))
                })
        })
        .collect();
    let to = if which == "upgrade" {
        layout["upgrade"]["words"]
            .as_str()
            .and_then(|w| crate::owner_text::shown_text(w, 120))
            .unwrap_or("Move to the next plan")
            .trim_start_matches("Move to ")
            .to_string()
    } else {
        "the new layout".to_string()
    };
    OwnerSignedStep {
        step: crate::chat_confirm::Step::PlanMove,
        safes: vec![machine.to_string()],
        facts: json!({"move": which, "package_ids": ids}),
        sentence: format!(
            "Move your agent to {to}. This adds {} in one permissions update, which you sign once. A plan that doesn't cover them is changed on Billing first.",
            names.join(", ")
        ),
        call_again: "submit_plan_move_signature (with the same safe and move)",
        no_common_owner: super::owner_chat_steps::NOT_ITS_OWNER,
        via_reference: false,
    }
}

fn plain(e: String) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e), None)
}

impl Service {
    async fn plan_move_now(&self, machine: &str, which: &str) -> Result<OwnerSignedStep, McpError> {
        let layout = self.owner_plan_layout(machine).await.map_err(plain)?;
        let adds = move_adds(&layout, which).map_err(plain)?;
        Ok(plan_move_step(machine, which, &layout, &adds))
    }

    /// Step 1 from chat: the signing link. Nothing changes.
    pub(crate) async fn present_plan_move(
        &self,
        machine: &str,
        which: &str,
    ) -> Result<CallToolResult, McpError> {
        let step = self.plan_move_now(machine, which).await?;
        let none = OwnerAnswer {
            confirm: None,
            signature: None,
            signer_address: None,
        };
        match self
            .owner_signed_gate_by("present_plan_move_for_signing", &step, &none)
            .await?
        {
            Err(asked) => Ok(asked),
            Ok(_) => Err(refusal(super::owner_chat_steps::SIGNATURE_REQUIRED)),
        }
    }

    /// Step 2 from chat: the owner's signature over exactly the staged move
    /// (re-read now: a move that adds anything else is refused), then its
    /// parts installed and staged as ONE permissions change.
    pub(crate) async fn submit_plan_move(
        &self,
        machine: &str,
        which: &str,
        confirm: &str,
        signature: &str,
        signer_address: Option<&str>,
    ) -> Result<Value, McpError> {
        let step = self.plan_move_now(machine, which).await?;
        let answer = OwnerAnswer {
            confirm: Some(confirm),
            signature: Some(signature).filter(|s| !s.trim().is_empty()),
            signer_address,
        };
        let owner = match self
            .owner_signed_gate_by("submit_plan_move_signature", &step, &answer)
            .await?
        {
            Ok(owner) => owner,
            Err(_) => return Err(refusal(super::owner_chat_steps::SIGNATURE_REQUIRED)),
        };
        let ids: Vec<String> = step.facts["package_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        self.stage_plan_move(machine, which, ids, owner)
            .await
            .map_err(plain)
    }

    /// Install each part (a plan that doesn't cover one is refused by
    /// install itself and nothing is staged), then ONE permissions change.
    async fn stage_plan_move(
        &self,
        machine: &str,
        which: &str,
        ids: Vec<String>,
        owner: alloy::primitives::Address,
    ) -> Result<Value, String> {
        let machine = machine.to_string();
        // Parts a stopped move already installed aren't installed again; every signed part is still staged below.
        let installed: Vec<String> = self
            .inner
            .packages
            .list(&machine)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.package_id)
            .collect();
        for id in ids.iter().filter(|id| !installed.contains(id)) {
            let refused = match self
                .install_package(rmcp::handler::server::wrapper::Parameters(
                    InstallPackageArgs {
                        machine: Some(machine.clone()),
                        package_id: id.clone(),
                        api_key: None,
                        accept_issues: None,
                        deep_audit: None,
                        allow_older_version: None,
                    },
                ))
                .await
            {
                Ok(r) if !r.is_error.unwrap_or(false) => None,
                Ok(r) => Some(
                    r.content
                        .first()
                        .and_then(|c| c.as_text().map(|t| t.text.clone()))
                        .unwrap_or_else(|| "The part could not be added.".into()),
                ),
                Err(e) => Some(e.message.to_string()),
            };
            if let Some(reason) = refused {
                // The signature was used up, so the answer carries a fresh link for the same move.
                let fresh = self
                    .present_plan_move(&machine, which)
                    .await
                    .ok()
                    .and_then(|r| {
                        r.content
                            .first()
                            .and_then(|c| c.as_text().map(|t| t.text.clone()))
                    })
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok());
                return Ok(json!({
                    "stage": "plan_change_needed",
                    "package_id": id,
                    "reason": crate::redact::scrub(reason.as_str()),
                    "fresh_signing": fresh,
                    "next": "Nothing was staged, and the owner's signature was used. If this needs a plan change, present the plan's price (present_subscription_quote) and follow its approval first. Then give the owner fresh_signing's link (or present this move again) and submit with its confirm reference.",
                }));
            }
        }
        // ONE permissions change in the existing checkout.
        let cfg = self
            .settings()
            .machines
            .get(&machine)
            .cloned()
            .filter(|c| !c.safe.is_zero())
            .ok_or("This Safe isn't set up yet.")?;
        let chain_id = crate::chain::chain_id_for(&crate::kit_chain::canonicalize(&cfg.chain))
            .ok_or("Unknown network")?;
        let scope = crate::owner::checkout_drafts::Scope {
            safe: machine.clone(),
            expected_safe: cfg.safe,
            expected_chain_id: chain_id,
            module: cfg.module,
        };
        let ctx = self.pipeline();
        let revision = crate::owner::checkout_drafts::load(&ctx, &scope)
            .map(|d| d.revision)
            .map_err(|e| crate::redact::scrub(&e))?;
        crate::owner::checkout_drafts::add(
            &ctx,
            &scope,
            revision,
            crate::owner::checkout_drafts::Intent::PermissionRoot {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                package_ids: ids.clone(),
                perp_market_revision: None,
                module_cooldown_seconds: None,
                remove_package_ids: None,
                update: None,
                confirm_positions_with_value: None,
                confirm_changed_positions: None,
            },
        )
        .map_err(|e| crate::redact::scrub(&e))?;
        ctx.audit.record(
            "plan_move",
            &machine,
            "local",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &json!({"by": "owner_signature", "signed_by": owner, "move": which,
                "package_ids": ids})
            .to_string(),
            None,
            None,
            None,
            None,
        );
        Ok(json!({
            "stage": "staged",
            "package_ids": ids,
            "next": "The parts are added as one permissions change. Prepare it like any pending change (prepare_checkout) and give the owner its signing step; they sign it once.",
        }))
    }
}

#[tool_router(router = plan_move_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. The plan layout of the Safe named by `safe`, in plain words: its plan and style, the next plan's parts (`upgrade`, all in one permissions update), the new layout's parts beside old packages (`layout_move`), and `smaller_plan` (moving to a smaller plan isn't available yet). To move from chat, call present_plan_move_for_signing with move upgrade or layout."
    )]
    pub(crate) async fn get_plan_layout(
        &self,
        Parameters(args): Parameters<PlanLayoutArgs>,
    ) -> Result<CallToolResult, McpError> {
        let v = self
            .owner_plan_layout(&args.safe)
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &v,
        ))]))
    }

    #[tool(
        description = "HEADLESS SIGNING step 1 of 2 (plan move, upgrade only). Show the move (upgrade or layout) as the exact message a current owner of the Safe signs: what it adds, the Safe and network, a one-time nonce and an expiry. Paste signing_link in chat, complete. Nothing changes until submit_plan_move_signature (the same `safe` and `move`, this call's `confirm` reference, the pasted `signature`) verifies the owner's signature. Moving to a smaller plan isn't available yet."
    )]
    pub(crate) async fn present_plan_move_for_signing(
        &self,
        Parameters(args): Parameters<PresentPlanMoveArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.present_plan_move(&args.safe, args.r#move.trim()).await
    }

    #[tool(
        description = "HEADLESS SIGNING step 2 of 2 (plan move). Pass the same `safe` and `move` as presented, the `confirm` reference and the pasted `signature`. Verify the pasted signature (a current owner of the Safe, read on chain, never the agent's own wallet, within its validity, once) against the exact message presented, refusing a move that no longer adds exactly what was signed; then install its parts and stage them as ONE permissions change in the checkout for the owner to sign once. A plan that doesn't cover a part is refused by install; change the plan first. The presentation alone changes nothing."
    )]
    pub(crate) async fn submit_plan_move_signature(
        &self,
        Parameters(args): Parameters<SubmitPlanMoveArgs>,
    ) -> Result<CallToolResult, McpError> {
        let v = self
            .submit_plan_move(
                &args.safe,
                args.r#move.trim(),
                &args.confirm,
                &args.signature,
                args.signer_address.as_deref(),
            )
            .await?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &v,
        ))]))
    }
}

#[cfg(test)]
#[path = "plan_move_tools_tests.rs"]
mod tests;
