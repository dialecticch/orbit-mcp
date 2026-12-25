//! Optional per-install Gas Top Up values.
use super::{Service, json_pretty};
use crate::gas_top_up::{self as gas, GasTopUpValues};
use alloy::primitives::Address;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;

#[cfg(feature = "write")]
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperatorGuardianFundingArgs {
    pub identity: crate::watchdog_settings::Identity,
    /// Required: the `plan_id` from the answer of prepare_operator_guardian_funding.
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub plan_id: Option<alloy::primitives::B256>,
}

#[cfg(feature = "write")]
impl OperatorGuardianFundingArgs {
    fn plan(&self) -> Result<alloy::primitives::B256, McpError> {
        self.plan_id.ok_or_else(|| {
            McpError::invalid_params(
                "plan_id is missing. It's in the answer of prepare_operator_guardian_funding. \
                 Without such a plan there is no transfer to look up; health_check shows the \
                 guardian's gas.",
                Some(serde_json::json!({
                    "code": "plan_id_missing", "retry": false,
                    "comes_from": "prepare_operator_guardian_funding", "see_also": "health_check",
                })),
            )
        })
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GasTopUpArgs {
    pub chain: String,
    /// Configured Safe name; required for multiple Safes on a chain.
    pub safe: Option<String>,
    /// Exact Safe address returned by the read; required once a Safe exists.
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_safe: Option<Address>,
    /// Exact revision returned by the read; required once a Safe exists.
    pub expected_revision: Option<String>,
}
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveGasTopUpArgs {
    pub chain: String,
    /// Configured Safe name; required for multiple Safes on a chain.
    pub safe: Option<String>,
    /// Exact Safe address returned by the read; required once a Safe exists.
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_safe: Option<Address>,
    /// Exact revision returned by the read; required once a Safe exists.
    pub expected_revision: Option<String>,
    pub values: GasTopUpValues,
}
/// Gas draft errors, with the core-credit refusal typed for chat and the page.
pub(crate) fn gas_error(e: crate::Error) -> McpError {
    match e {
        crate::Error::CoreCreditViaForwarder { chain, recipient } => McpError::invalid_params(
            crate::gas_top_up::core_system_notice(&recipient),
            Some(
                serde_json::json!({"code": crate::gas_top_up::CORE_CREDIT_VIA_FORWARDER, "chain": chain, "recipient": recipient, "route": "core_hype_top_up"}),
            ),
        ),
        other => error(other),
    }
}
/// An enable refused because the approved spending plan pays the guardian's gas
/// first is a wait; the agent's step (`PLAN_PAYS_GUARDIAN`) rides in `next`.
/// `operator_funding` is the agent wallet's own gas ask (amount and address)
/// while the guardian's line waits on it.
#[cfg(feature = "write")]
pub(crate) fn protection_refusal(
    e: String,
    chain_id: u64,
    operator_funding: Option<serde_json::Value>,
) -> McpError {
    if e != super::protection_tools::PLAN_PAYS_GUARDIAN {
        // Every other refusal: the agent's message as before, with a stable code and the
        // owner's sentence.
        let (code, words) = super::protection_tools::refusal(Some(&e), chain_id);
        let mut data = crate::writes::nonce_slot::refusal_data(&e)
            .unwrap_or_else(|| serde_json::json!({"code": code, "owner_words": words}));
        if matches!(code, "protection_busy" | "protection_waiting_for_gas") {
            data["retry"] = true.into();
        }
        return McpError::invalid_params(crate::redact::scrub(&e), Some(data));
    }
    // Nothing turns it on by itself after the gas arrives, so the words say
    // what can be done then.
    let words = super::protection_tools::waiting_for_gas_words(chain_id);
    McpError::invalid_params(
        words.clone(),
        Some({
            let mut data = serde_json::json!({
                "code": "protection_waiting_for_gas",
                "owner_words": words,
                "retry": true,
                "next": super::protection_tools::PLAN_PAYS_GUARDIAN,
            });
            if let Some(funding) = operator_funding {
                data["operator_funding"] = funding;
            }
            data
        }),
    )
}
/// An enable answer that turned nothing on, as a refusal: the plan the owner approved was
/// replaced by one that needs their approval (`protection_plan_changed`), or this revision's run
/// was refused. The answer itself rides in `data.plan`, its next step in `data.next`. `None` for
/// anything else (on, turning on, or a transfer pending on chain).
#[cfg(feature = "write")]
pub(crate) fn enable_refused(
    value: &serde_json::Value,
    requested: alloy::primitives::B256,
) -> Option<McpError> {
    let revision =
        serde_json::from_value::<alloy::primitives::B256>(value["revision"].clone()).ok();
    let (code, words, message) = if revision != Some(requested) {
        (
            "protection_plan_changed".to_string(),
            super::protection_tools::PLAN_CHANGED_WORDS.to_string(),
            value["next"]
                .as_str()
                .unwrap_or(super::protection_tools::PLAN_CHANGED_WORDS)
                .to_string(),
        )
    } else if value["lastEnable"] == "refused" && value["refusal"].is_object() {
        (
            value["refusal"]["code"].as_str()?.to_string(),
            value["refusal"]["owner_words"].as_str()?.to_string(),
            value["reason"].as_str().unwrap_or_default().to_string(),
        )
    } else {
        return None;
    };
    let mut data = serde_json::json!({
        "code": code,
        "owner_words": words,
        "next": value["next"],
        "plan": value,
    });
    // A refusal at a held nonce names the holding send and the call that settles it.
    if value["refusal"]["code"] == crate::writes::nonce_slot::CODE {
        data["operation"] = value["refusal"]["operation"].clone();
        data["next"] = value["refusal"]["next"].clone();
    }
    Some(McpError::invalid_params(
        crate::redact::scrub(&message),
        Some(data),
    ))
}
#[cfg(feature = "write")]
impl Service {
    /// The agent wallet's gas ask when the guardian's funding waits on it (the
    /// guardian needs gas and the agent wallet is short of what sending it
    /// costs). Read only: the plan is never saved. `None` when nothing is short
    /// or a read failed.
    async fn guardian_waits_for_agent_gas(
        &self,
        identity: &crate::watchdog_settings::Identity,
    ) -> Option<serde_json::Value> {
        let ctx = self.pipeline();
        let plan = crate::writes::guardian_funding::inspect(&ctx, identity)
            .await
            .ok()?;
        if plan.amount_raw.is_zero() || plan.operator_shortfall_raw.is_zero() {
            return None;
        }
        Some(
            self.remaining_operator_funding(&plan.chain, plan.operator, Some(&identity.safe))
                .await,
        )
    }
}
fn error(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}
use crate::settings_consent::DRAFT_LOCK;
impl Service {
    fn gas_identities(
        &self,
        chain: &str,
    ) -> Result<(Option<String>, Option<String>, Option<String>), McpError> {
        gas::canonical_chain(chain).map_err(error)?;
        let settings = self.settings();
        let candidates: Vec<_> = settings
            .machines
            .iter()
            .filter(|(_, c)| {
                crate::chain::chain_id_for(&c.chain) == crate::chain::chain_id_for(chain)
                    && c.safe != Address::ZERO
            })
            .collect();
        if candidates.len() > 1 {
            return Err(error(
                "Gas Top Up requires one unambiguous Safe on this chain",
            ));
        }
        let operator = candidates
            .first()
            .and_then(|(_, c)| c.read_operator(self.signer_operator()))
            .or(self.signer_operator())
            .map(|a| a.to_checksum(None));
        let guardian = candidates
            .first()
            .and_then(|(_, c)| {
                crate::settings::guardian_address_for(c, &settings.state_dir()).map(|g| g.address)
            })
            .or_else(|| {
                crate::settings::keystore_recorded_address(
                    &crate::settings::guardian_keystore_path(&settings.state_dir()),
                )
            })
            .map(|a| a.to_checksum(None));
        Ok((
            operator,
            guardian,
            candidates.first().map(|(n, _)| (*n).clone()),
        ))
    }
    /// The operator and guardian the gas draft is read against, resolved as
    /// `gas_status` does.
    fn gas_role_addresses(
        &self,
        settings: &crate::settings::Settings,
        scope: &super::feature_scope::FeatureScope,
        chain: &str,
    ) -> Result<(Option<Address>, Option<Address>), McpError> {
        let (operator, guardian, _) = if let Some(name) = &scope.safe {
            let cfg = &settings.machines[name];
            (
                cfg.read_operator(self.signer_operator())
                    .map(|a| a.to_checksum(None)),
                crate::settings::guardian_address_for(cfg, &settings.state_dir())
                    .map(|g| g.address.to_checksum(None)),
                Some(name.clone()),
            )
        } else {
            self.gas_identities(chain)?
        };
        Ok((
            operator.and_then(|a| a.parse().ok()),
            guardian.and_then(|a| a.parse().ok()),
        ))
    }
    pub(super) async fn gas_status(
        &self,
        chain: &str,
        requested: Option<&str>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        gas::canonical_chain(chain).map_err(error)?;
        let scope = super::feature_scope::resolve(&settings, chain, requested)?;
        let chain = scope.chain.as_str();
        let draft_origin = scope.draft_origin(&settings.state_dir(), "gas-top-up-drafts")?;
        let draft = scope.gas_draft(&settings.state_dir())?;
        let machine = scope.safe.clone();
        let guardian_source = machine
            .as_ref()
            .and_then(|name| {
                crate::settings::guardian_address_for(
                    &settings.machines[name],
                    &settings.state_dir(),
                )
            })
            .map(|identity| identity.source)
            .or_else(|| {
                crate::settings::keystore_recorded_address(
                    &crate::settings::guardian_keystore_path(&settings.state_dir()),
                )
                .map(|_| crate::settings::GuardianSource::Keystore)
            });
        let (operator, guardian, _) = if let Some(name) = &machine {
            let cfg = &settings.machines[name];
            (
                cfg.read_operator(self.signer_operator())
                    .map(|a| a.to_checksum(None)),
                crate::settings::guardian_address_for(cfg, &settings.state_dir())
                    .map(|g| g.address.to_checksum(None)),
                Some(name.clone()),
            )
        } else {
            self.gas_identities(chain)?
        };
        let confirmed = operator
            .as_deref()
            .zip(guardian.as_deref())
            .is_some_and(|(o, g)| gas::require_confirmed(&draft, chain, o, g).is_ok());
        let mut active = serde_json::Value::Null;
        let mut active_verified = false;
        let mut guardian_authorized: Option<bool> = None;
        let mut permission =
            serde_json::json!({"status":"unknown","reason":"No observed Safe root"});
        let mut package_installed = false;
        let mut recipient_binding_supported = false;
        // The wait between two top-ups the installed package carries on this network, if any.
        let mut package_interval: Option<u64> = None;
        if let Some(machine) = &machine {
            let installed = self.inner.packages.list(machine).map_err(error)?;
            package_interval = crate::chain::chain_id_for(chain).and_then(|id| {
                installed
                    .iter()
                    .filter(|p| p.package_id == "dialectic/gas-top-up")
                    .find_map(|p| gas::package_interval(&p.manifest, id))
            });
            package_installed = installed
                .iter()
                .any(|p| p.package_id == "dialectic/gas-top-up");
            recipient_binding_supported = installed.iter().any(|p| {
                p.package_id == "dialectic/gas-top-up"
                    && matches!(
                        p.manifest
                            .metadata
                            .permission_template
                            .as_ref()
                            .map(|t| &t.kind),
                        Some(crate::packages::PermissionTemplateKind::GasFixedRecipientsV1)
                    )
                    && crate::chain::chain_id_for(chain)
                        .is_some_and(|id| p.manifest.chain_section(id).is_some())
                    && crate::packages::validate_permission_template(&p.manifest).is_ok()
            });
            let cfg = self.machine_cfg(machine)?;
            let providers = self.providers();
            if let Ok(provider) = providers.get(chain)
                && let Ok(Some((root, authorized))) =
                    tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        if crate::chain::read_cache::chain_id(&provider).await.ok()
                            != crate::chain::chain_id_for(chain)
                        {
                            return None;
                        }
                        let root =
                            crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                                .await
                                .ok()?;
                        let authorized = if let Some(address) = guardian
                            .as_deref()
                            .and_then(|value| value.parse::<Address>().ok())
                        {
                            crate::chain::module::IMakinaXModule::new(cfg.module, &provider)
                                .isGuardian(address)
                                .call()
                                .await
                                .ok()
                        } else {
                            None
                        };
                        Some((root, authorized))
                    })
                    .await
            {
                guardian_authorized = authorized;
                let root_text = format!("{root:?}");
                let libraries = self.libraries();
                #[cfg(feature = "write")]
                let stale = self.live_root_is_reviewed(machine, &root_text).await;
                #[cfg(not(feature = "write"))]
                let stale = false;
                permission = super::gas_health::active_permission(
                    libraries.get(machine),
                    Some(&root_text),
                    stale,
                    crate::chain::chain_id_for(chain),
                );
                if let Some(stored) = crate::compose::load_caliber_for_root(
                    &settings.state_dir(),
                    machine,
                    &root_text,
                ) {
                    let (editable, other): (Vec<_>, Vec<_>) = permission["permissions"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .partition(|p| {
                            p["action"]
                                .as_str()
                                .and_then(|a| libraries.get(machine)?.get(a).ok())
                                .is_some_and(|a| {
                                    stored.doc.positions.iter().any(|p| {
                                        p.position_id == a.instruction.position_id.to_string()
                                            && p.source == "package:dialectic/gas-top-up"
                                    })
                                })
                        });
                    permission["permissions"] = serde_json::json!(editable);
                    permission["other_package_permissions"] = serde_json::json!(other);
                } else {
                    permission = serde_json::json!({"status":"unknown","reason":"No stored permission provenance","permissions":[]});
                }
                let path = settings
                    .state_dir()
                    .join("gas-top-up-roots")
                    .join(format!("{root:x}.json"));
                if let Ok(bytes) = std::fs::read(path) {
                    let recorded: serde_json::Value =
                        serde_json::from_slice(&bytes).map_err(error)?;
                    let matches = if let Some(rows) = recorded["values"]["recipients"].as_array() {
                        permission["permissions"].as_array().is_some_and(|entries| {
                            rows.len() == entries.len()
                                && rows.iter().all(|row| {
                                    entries.iter().any(|entry| {
                                        entry["recipient"]
                                            .as_str()
                                            .and_then(|s| s.parse::<Address>().ok())
                                            == row["recipient"]
                                                .as_str()
                                                .and_then(|s| s.parse::<Address>().ok())
                                            && entry["amount_base_units"] == row["amount"]
                                    })
                                })
                        })
                    } else {
                        ["operator", "guardian"].iter().all(|role| {
                            permission["permissions"].as_array().is_some_and(|entries| {
                                entries.iter().any(|entry| {
                                    entry["recipient"]
                                        .as_str()
                                        .and_then(|s| s.parse::<Address>().ok())
                                        == recorded["values"][format!("{role}_address")]
                                            .as_str()
                                            .and_then(|s| s.parse::<Address>().ok())
                                        && entry["amount_base_units"]
                                            == recorded["values"][format!("{role}_amount")]
                                })
                            })
                        })
                    };
                    if matches && recorded["root"].as_str() == Some(&root_text) {
                        active = recorded;
                        active_verified = true;
                    }
                }
            }
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "chain":chain, "draft_origin":draft_origin, "scope":scope, "safe":scope.safe, "safe_address":scope.safe_address,
                "package_status":if machine.is_none() { "unknown" } else if package_installed { "installed" } else { "not_installed" },
                "draft":if scope.draft_editable {Some(&draft)} else {None}, "confirmed_for_current_recipients":confirmed && scope.draft_editable,
                "operator_address":operator, "guardian_address":guardian,
                // Legacy amounts that are not sent (a role with no recipient row).
                "legacy_amounts_not_sent":gas::legacy_amounts_not_sent(&draft.values, operator.as_deref().and_then(|a| a.parse().ok()), guardian.as_deref().and_then(|a| a.parse().ok())),
                "guardian_identity":{"source":guardian_source,"onchain_authorized":guardian_authorized,"state":match guardian_authorized {Some(true)=>"authorized",Some(false)=>"awaiting_owner_activation",None=>"authority_unverified"}},
                "active":active,"active_verified":active_verified,"active_permission":permission,"package_installed":package_installed,
                "recipient_binding_supported":recipient_binding_supported,
                // Seconds the Safe makes each wallet wait between two top-ups, with the installed package; null when it sets none.
                "min_interval_seconds":package_interval,
                "recipient_role_effect":"Receiving a top-up grants no operator, guardian or module role",
                // How these values are approved; read-only.
                "approval":self.settings_approval(crate::settings_consent::Kind::GasTopUp, chain, machine.as_deref(), scope.safe_address),
                "next":format!("{} Optional: skip instead. Only a composed root approved and executed in the user's Safe grants authority. {}", crate::settings_consent::READ_NEXT, gas::agent_amount_rule(package_interval))
            }),
        ))]))
    }
}
#[cfg(feature = "write")]
#[tool_router(router = root_update_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ ONLY. Verify the exact Safes on both networks, their active roots and native bridge controls, installed signed CCTP route and the sending Safe's fresh canonical USDC for a copyable add-chain example. No quote, simulation, signing, transfer or configuration write. `routeAvailable` is true whenever a result is returned: an unavailable route is an error, not a false, and the sending Safe's balance is reported in `balanceRaw` rather than gating the verdict. Evidence expires in at most 30 seconds; execution must use the existing bridge planner. Name the Safe bridged from with source_safe and the Safe bridged to with safe; expected_source_safe, expected_source_chain_id, expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn get_setup_bridge_eligibility(
        &self,
        Parameters(args): Parameters<super::bridge_eligibility::Args>,
    ) -> Result<CallToolResult, McpError> {
        let value = self.bridge_eligibility(args).await.map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "LOCAL REVIEW. Plan exact Safe-scoped guardian protection without signing, sending, approving, or starting a daemon. Prefer a verified active Safe top-up, with a bounded supported wrapped-native shortfall conversion; otherwise display the bounded operator-native fallback. Preserve operator gas reserve. Reconcile prior exact receipts and policy reviews; unresolved sends block another plan. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn get_protection_plan(
        &self,
        Parameters(identity): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let value = self.protection_plan(identity).await.map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "SIGNS AND MAY BROADCAST. Enable protection with the exact plan revision get_protection_plan shows. A plan's offer is a new payment in place of an open one: the user has to see its new amount and say yes first, and only then is it enabled, with its revision and replaces. When that plan names already_approved_by (the owner's executed setup or spending plan covers it), follow its next without asking again (under a spending plan, run_funding_plan pays the guardian first and enable then needs no money); otherwise only after the owner's explicit review of this exact plan revision, Safe, source, guardian, amount, conversion and total fee budget. Retains normal signed permissions and policy approval; bounds every funding step and operator reserve. Exact receipt recovery prevents duplicate funding. Starts monitoring only after guardian funding is verified; only a fresh matching daemon cycle establishes completion. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn enable_guardian_protection(
        &self,
        Parameters(args): Parameters<super::protection_tools::EnableArgs>,
    ) -> Result<CallToolResult, McpError> {
        let chain_id = args.identity.expected_chain_id;
        let identity = args.identity.clone();
        let requested = args.revision;
        let value = match self.enable_protection(args).await {
            Ok(value) => value,
            Err(e) => {
                let funding = if e == super::protection_tools::PLAN_PAYS_GUARDIAN {
                    self.guardian_waits_for_agent_gas(&identity).await
                } else {
                    None
                };
                return Err(protection_refusal(e, chain_id, funding));
            }
        };
        if let Some(refused) = enable_refused(&value, requested) {
            return Err(refused);
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "LOCAL PLAN ONLY. Prepare an exact scoped operator-own-native-funds guardian shortfall quote, including fee budget and retained operator gas reserve. Sends nothing. This is the explicit fallback source; prefer a usable active Safe guardian top-up permission. Review source, recipient, amount and fee before executing this plan. Does not claim watchdog protection. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn prepare_operator_guardian_funding(
        &self,
        Parameters(identity): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.pipeline();
        let value = crate::writes::guardian_funding::prepare(&ctx, &identity)
            .await
            .map_err(error)?;
        if !crate::writes::guardian_funding::same_context(&ctx, &self.pipeline(), &identity) {
            return Err(error("Funding scope changed; refresh the plan"));
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "READ ONLY. Observe the exact reviewed operator-native guardian funding plan and mined receipt. No signing, sending, local activation or daemon changes. Transfer confirmation does not establish guardian reserve or fresh watchdog health. Missing or ambiguous evidence stays unverified. Name the Safe with safe and pass the original plan_id; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn get_operator_guardian_funding_status(
        &self,
        Parameters(args): Parameters<OperatorGuardianFundingArgs>,
    ) -> Result<CallToolResult, McpError> {
        let plan_id = args.plan()?;
        let ctx = self.pipeline();
        let value = crate::writes::guardian_funding::status(&ctx, plan_id, &args.identity)
            .await
            .map_err(error)?;
        if !crate::writes::guardian_funding::same_context(&ctx, &self.pipeline(), &args.identity) {
            return Err(error("Funding scope changed; refresh this status"));
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "SIGNS AND BROADCASTS from the operator's own native balance, only after explicit review of this exact plan ID, source, guardian, native amount and fee budget. Rechecks exact Safe/module/chain/guardian and retained operator reserve. Retries identical signed bytes; a transfer the network has priced out is signed again at the same nonce, within the reviewed gas ceiling. Unresolved prior transfers block a new plan. This funding transfer alone does not start or verify watchdog protection. Name the Safe with safe and pass the reviewed plan_id; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn execute_operator_guardian_funding(
        &self,
        Parameters(args): Parameters<OperatorGuardianFundingArgs>,
    ) -> Result<CallToolResult, McpError> {
        let plan_id = args.plan()?;
        let ctx = self.pipeline();
        let before = ctx.clone();
        let value = crate::writes::guardian_funding::execute(ctx, plan_id, &args.identity, || {
            crate::writes::guardian_funding::same_context(&before, &self.pipeline(), &args.identity)
        })
        .await
        .map_err(|why| {
            let code = super::protection_tools::earlier_top_up_code(&why);
            let mut e = error(why);
            e.data = code.map(|c| serde_json::json!({"code": c}));
            e
        })?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "READ ONLY. Exact Safe-scoped local watchdog configuration, desired/applied revision, process identity and verified cycle health. Opening settings never funds, starts or changes the watchdog. Process rules are distinct from signed mandate/on-chain controls. Name the Safe with safe; expected_safe and expected_chain_id are optional checks."
    )]
    pub(crate) async fn get_watchdog_settings(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let value = crate::watchdog_settings::overview(&self.settings(), &args).map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "LOCAL PROCESS RESTART. Only after explicit user review of the exact watchdog instance, saved revision and current RPC revision. Requests a cooperative stop at a durable poll boundary, preserves all covered Safes/keys/settings/checkpoints, refreshes configured RPC snapshots, then starts through the existing verified watchdog startup flow. An old process that stops late is waited for by Orbit itself (status stop_pending): don't call again. Never starts what the user turned off (status turned_off). When a service (systemd/launchd) runs the watchdog it saves the same checked refresh, never stops or starts a process, and answers code supervised with unit, config_refreshed and the restart step for that service. No forced kill, transaction signing or funding. Pending stop/start and unavailable legacy process stay unverified; only a fresh exact cycle proves protection. Pass get_watchdog_settings restart.call_args exactly as given (safe, expected_safe, expected_chain_id, expected_revision, expected_rpc_revision, expected_instance_id); never the nested restart.review."
    )]
    pub(crate) async fn restart_watchdog(
        &self,
        Parameters(args): Parameters<crate::watchdog_restart::RestartArgs>,
    ) -> Result<CallToolResult, McpError> {
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        // A service manager runs the watchdog; never stop it or spawn a second,
        // unsupervised one beside it. Still save the exact reviewed refresh for
        // the service's own restart to apply.
        if let Some(supervisor) = crate::watchdog_restart::supervisor(&self.state_dir()) {
            // The guardian gas check a normal restart makes before starting.
            let health = self.gas_health(&args.identity.safe, None).await;
            if health["guardian"]["sufficient"] != true {
                return Err(McpError::invalid_params(
                    "The guardian's gas isn't confirmed, so Orbit didn't change the watchdog. Add gas for the guardian (fund_guardian), then try again.",
                    Some(serde_json::json!({
                        "code":"supervised","unit":crate::watchdog_restart::unit_of(&supervisor),
                        "retry":false,"config_refreshed":false,"guardian":health["guardian"],
                    })),
                ));
            }
            let settings = self.settings();
            let value =
                crate::watchdog_restart::refresh_supervised(&settings, &args, &supervisor, || {
                    self.settings()
                })
                .map_err(|(words, data)| McpError::invalid_params(words, Some(data)))?;
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &value,
            ))]));
        }
        if !std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("orbit-watchdog")))
            .is_some_and(|p| p.is_file())
        {
            return Err(error(
                "Install the complete matching Orbit release before restarting its watchdog; the current process was not stopped",
            ));
        }
        #[cfg(not(feature = "write"))]
        {
            Err(error(
                "Restarting protection requires the write-enabled Orbit; nothing was stopped",
            ))
        }
        #[cfg(feature = "write")]
        {
            self.restart_and_start(args, _guard).await
        }
    }
    #[tool(
        description = "LOCAL CONFIG WRITE. Apply an explicitly reviewed revision of effective watchdog poll/strike/absolute-loss settings to the exact Safe's process. Applies to all covered Safes, preserves covered Safes, keys, RPCs and observations, and requires a fresh matching cycle before claiming protection. Does not change signed mandate or on-chain controls, fund or start any daemon. Name the Safe with safe; expected_safe and expected_chain_id are optional checks. Tightening is a plain step. A change that protects less (loss limit raised or removed, slower checks, higher bleed threshold, more strikes, smaller window multiple) answers status needs_owner_signature with signing_link: paste it in chat complete and, when the owner pastes a signature back, call again with the same edit plus confirm and signature."
    )]
    pub(crate) async fn apply_watchdog_settings(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Edit>,
    ) -> Result<CallToolResult, McpError> {
        // A loosening from chat needs the owner's signature first.
        if let Some(asked) = self.watchdog_owner_gate(&args).await? {
            return Ok(asked);
        }
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        let value = crate::watchdog_settings::apply(&self.settings(), args).map_err(error)?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
    #[tool(
        description = "READ ONLY. Check the exact saved reviewed initial or replacement root batch by Safe, chain and Safe transaction hash. Reuses the finalizer's exact ExecutionSuccess and nonce verification; returns receipt identity, current postconditions and separate local activation. No signing, proposal, finalization, funding or watchdog action. Unknown/unavailable evidence refuses; never substitute signatures or matching root state for execution. A transaction Orbit never saved a review for answers reviewed_by_orbit=false with state executed or reverted (only with the Safe's own execution event on chain), superseded (only when the chain shows another transaction took its nonce), queued_next, queued_behind, not_found, other_safe or unknown (retry shortly), and a plain sentence. Name the Safe with safe and pass safe_tx_hash for the original reviewed batch; expected_safe and expected_chain_id are optional checks. A setup batch replaced by a newer one (Orbit planned this wallet's module again) answers superseded=true with execution_status superseded: never ask the owner to approve it; relay its `next` sentence and use the new setup."
    )]
    pub(crate) async fn get_reviewed_batch_status(
        &self,
        Parameters(args): Parameters<super::finalize_setup::ReviewedBatchStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        let value = self.reviewed_batch_status(args).await?;
        Ok(CallToolResult::success(vec![Content::text(
            super::json_pretty(&value),
        )]))
    }

    #[tool(
        description = "LOCAL FORK SIMULATION. Retry the exact immutable saved initial setup batch after fixing RPC or simulator configuration. Name the Safe with safe and pass safe_tx_hash for the original reviewed batch; expected_safe and expected_chain_id are optional checks. Requires an unchanged current Safe nonce. Sequentially replays original bytes as the Safe on a fresh local fork (not atomic Safe execution or current readiness), checks current setup requirements against the exact saved root, and appends separate simulation evidence with source block identity. Does not generate or replace a batch, sign, propose, execute on the source chain, or activate configuration. Unknown, failed and stale evidence remain unverified."
    )]
    pub(crate) async fn simulate_reviewed_setup(
        &self,
        Parameters(args): Parameters<super::finalize_setup::ReviewedBatchStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        let value = self.simulate_reviewed_setup_batch(args).await?;
        Ok(CallToolResult::success(vec![Content::text(
            super::json_pretty(&value),
        )]))
    }

    #[tool(
        description = "LOCAL FILES + chain verification. After the user executes the exact reviewed permission-update batch, verify its successful transaction, root and saved preimage, then activate that exact rootfile locally. Refuses pending/rejected/stale/different batches and unrelated config changes. Sends no transaction; repeated successful activation is idempotent."
    )]
    pub(crate) async fn finalize_root_update(
        &self,
        Parameters(args): Parameters<super::finalize_setup::FinalizeRootUpdateArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, _) = self.resolve_machine(args.machine)?;
        let pipeline = self.pipeline();
        let _guard = pipeline.send_lock.lock().await;
        if let Some(hash) = args.safe_tx_hash {
            super::finalize_setup::check_saved_update_hash(
                &self.settings().state_dir(),
                &machine,
                hash,
            )?;
        }
        self.finalize_reviewed_root_update(&machine).await
    }
}
#[tool_router(router = gas_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Requires chain; pass safe (configured name) to bind a specific Safe. Returns canonical scope, package_status and chain-confirmed active permissions. Ambiguous chain-only reads refuse. Drafts bind the exact Safe. Defaults are suggestions, never approval: the owner approves saved values when they sign the batch that carries them; `approval` says where they stand."
    )]
    pub(crate) async fn get_gas_top_up(
        &self,
        Parameters(args): Parameters<super::feature_scope::FeatureStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.gas_status(&args.chain, args.safe.as_deref()).await
    }
    #[tool(
        description = "LOCAL FILES. For a configured Safe, pass safe, expected_safe and expected_revision from the current read. Save the user's editable optional Gas Top Up draft in native decimal units using chain and values. Does not activate permissions. Explicit edits replace suggestions; active roots remain unchanged. Show the returned amounts, chain and actual recipients to the user, then compose; the user approves them when they sign the batch."
    )]
    pub(crate) async fn save_gas_top_up_draft(
        &self,
        Parameters(mut args): Parameters<SaveGasTopUpArgs>,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        #[cfg(feature = "write")]
        let _selection_guard = pipeline.send_lock.lock().await;
        let settings = self.settings();
        let scope = super::feature_scope::resolve(&settings, &args.chain, args.safe.as_deref())?;
        args.chain = scope.chain.clone();
        let state = settings.state_dir();
        {
            let _lock = DRAFT_LOCK.lock().map_err(error)?;
            let draft = scope.gas_draft(&state)?;
            super::feature_scope::guard(
                &scope,
                args.expected_safe,
                args.expected_revision.as_deref(),
                &draft.revision,
            )?;
            // Validate explicit values before any migration is persisted.
            gas::validate_values(&args.chain, &args.values).map_err(gas_error)?;
            // The legacy pair reports what the recipient rows send.
            let (operator, guardian) = self.gas_role_addresses(&settings, &scope, &args.chain)?;
            // Custom rows never pay one of Orbit's own wallets; the
            // operator and guardian rows are the package's purpose.
            let held =
                crate::held_addresses::HeldAddresses::collect(&settings, self.signer_operator())
                    .map_err(gas_error)?;
            let roles: Vec<Address> = operator.into_iter().chain(guardian).collect();
            gas::refuse_held_recipients(args.values.recipients.as_deref(), &held, &roles)
                .map_err(gas_error)?;
            gas::sync_legacy_amounts(&mut args.values, operator, guardian);
            scope.migrate_gas(&state)?;
            gas::save_scoped_unless_same(
                &state,
                &args.chain,
                args.values,
                scope.safe_address,
                (operator, guardian),
            )
            .map_err(gas_error)?;
        }
        self.gas_status(&args.chain, args.safe.as_deref()).await
    }
    #[tool(
        description = "LOCAL FILES. For a configured Safe, pass safe, expected_safe and expected_revision from the current read. Skip optional Gas Top Up during onboarding for the required chain. Grants no new transfer permission and preserves any already active root. Initial operator/guardian gas and watchdog readiness remain separate. Adding it later is a package update the owner approves."
    )]
    pub(crate) async fn skip_gas_top_up(
        &self,
        Parameters(mut args): Parameters<GasTopUpArgs>,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        #[cfg(feature = "write")]
        let _selection_guard = pipeline.send_lock.lock().await;
        let settings = self.settings();
        let scope = super::feature_scope::resolve(&settings, &args.chain, args.safe.as_deref())?;
        args.chain = scope.chain.clone();
        let state = settings.state_dir();
        {
            let _lock = DRAFT_LOCK.lock().map_err(error)?;
            let draft = scope.gas_draft(&state)?;
            super::feature_scope::guard(
                &scope,
                args.expected_safe,
                args.expected_revision.as_deref(),
                &draft.revision,
            )?;
            scope.migrate_gas(&state)?;
            gas::skip_scoped(&state, &args.chain, scope.safe_address).map_err(error)?;
        }
        self.gas_status(&args.chain, args.safe.as_deref()).await
    }
}

#[cfg(all(test, feature = "write"))]
mod protection_refusal_tests {
    /// The spending-plan wait reads as a wait, with the agent's step kept apart;
    /// other refusals are unchanged.
    #[test]
    fn a_plan_paid_guardian_is_a_wait_in_plain_words() {
        let e = super::protection_refusal(
            crate::tools::protection_tools::PLAN_PAYS_GUARDIAN.into(),
            1,
            None,
        );
        assert_eq!(
            e.message,
            "Protection is waiting for gas on Ethereum. Once it arrives, you can turn it on."
        );
        let data = e.data.unwrap();
        assert_eq!(data["code"], "protection_waiting_for_gas");
        assert_eq!(
            data["next"],
            crate::tools::protection_tools::PLAN_PAYS_GUARDIAN
        );
        assert!(data.get("operator_funding").is_none(), "{data}");
        assert_eq!(
            data["owner_words"],
            "Protection is waiting for gas on Ethereum. Once it arrives, you can turn it on."
        );
        let other = super::protection_refusal("Something else".into(), 1, None);
        assert_eq!(other.message, "Something else");
        let words = crate::tools::protection_tools::waiting_for_gas_words(999);
        assert!(words.contains("gas on HyperEVM."), "{words}");
    }

    /// While the plan's guardian line waits on the agent wallet's gas, the refusal
    /// carries the amount and address (`operator_funding`).
    #[test]
    fn a_guardian_waiting_on_agent_gas_carries_the_gas_ask() {
        let funding = serde_json::json!({"address": "0x0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a",
            "shortfall_wei": "1000"});
        let e = super::protection_refusal(
            crate::tools::protection_tools::PLAN_PAYS_GUARDIAN.into(),
            1,
            Some(funding.clone()),
        );
        let data = e.data.unwrap();
        assert_eq!(data["code"], "protection_waiting_for_gas");
        assert_eq!(data["operator_funding"], funding);
        // Only the plan-pays refusal carries it.
        let other = super::protection_refusal("Something else".into(), 1, Some(funding));
        assert!(other.data.unwrap().get("operator_funding").is_none());
        // Wired: the enable tool reads the guardian's plan and asks only when the agent wallet is short.
        const SRC: &str = include_str!("gas_tools.rs");
        let prod = SRC
            .split("#[cfg(all(test, feature = \"write\"))]")
            .next()
            .unwrap();
        assert!(prod.contains("self.guardian_waits_for_agent_gas(&identity)"));
        assert!(prod.contains("plan.operator_shortfall_raw.is_zero()"));
    }
}

#[cfg(test)]
mod legacy_amount_tests {
    use super::*;
    use crate::gas_top_up::{self as gas, GasRecipient};

    /// The legacy operator_amount/guardian_amount carry the amounts of the
    /// operator's and guardian's recipient rows, not the package defaults.
    #[tokio::test]
    async fn legacy_amounts_follow_the_recipient_rows_that_will_be_sent() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let op = Address::repeat_byte(0x11);
        let guardian = Address::repeat_byte(0x22);
        {
            let mut settings = service.inner.settings.write().unwrap();
            let cfg = settings.machines.get_mut("demo").unwrap();
            cfg.operator_address = Some(op);
            cfg.guardian_address = Some(guardian);
        }
        let safe = service.settings().machines["demo"].safe;
        let read = |r: CallToolResult| -> serde_json::Value {
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        };
        let before = read(
            service
                .get_gas_top_up(Parameters(
                    serde_json::from_value(serde_json::json!({"chain":"mainnet","safe":"demo"}))
                        .unwrap(),
                ))
                .await
                .unwrap(),
        );
        let mut values: gas::GasTopUpValues =
            serde_json::from_value(before["draft"]["values"].clone()).unwrap();
        values.recipients = Some(vec![
            GasRecipient {
                recipient: op.to_checksum(None),
                amount: "0.0007".into(),
            },
            GasRecipient {
                recipient: guardian.to_checksum(None),
                amount: "0.0003".into(),
            },
        ]);
        let after = read(
            service
                .save_gas_top_up_draft(Parameters(SaveGasTopUpArgs {
                    chain: "mainnet".into(),
                    safe: Some("demo".into()),
                    expected_safe: Some(safe),
                    expected_revision: before["draft"]["revision"].as_str().map(str::to_string),
                    values,
                }))
                .await
                .unwrap(),
        );
        let v = &after["draft"]["values"];
        assert_eq!(v["operator_amount"], "0.0007", "{after}");
        assert_eq!(v["guardian_amount"], "0.0003", "{after}");
    }

    /// A role with no recipient row receives nothing, so its legacy amount is
    /// reported as not sent, per role.
    #[tokio::test]
    async fn a_role_without_a_row_is_reported_as_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let op = Address::repeat_byte(0x11);
        let guardian = Address::repeat_byte(0x22);
        {
            let mut settings = service.inner.settings.write().unwrap();
            let cfg = settings.machines.get_mut("demo").unwrap();
            cfg.operator_address = Some(op);
            cfg.guardian_address = Some(guardian);
        }
        let safe = service.settings().machines["demo"].safe;
        let read = |r: CallToolResult| -> serde_json::Value {
            serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
        };
        let args = || {
            serde_json::from_value(serde_json::json!({"chain":"mainnet","safe":"demo"})).unwrap()
        };
        let before = read(service.get_gas_top_up(Parameters(args())).await.unwrap());
        assert!(
            before["legacy_amounts_not_sent"]
                .as_array()
                .is_some_and(|a| a.is_empty()),
            "{before}"
        );
        let mut values: gas::GasTopUpValues =
            serde_json::from_value(before["draft"]["values"].clone()).unwrap();
        values.recipients = Some(vec![GasRecipient {
            recipient: op.to_checksum(None),
            amount: "0.0007".into(),
        }]);
        let after = read(
            service
                .save_gas_top_up_draft(Parameters(SaveGasTopUpArgs {
                    chain: "mainnet".into(),
                    safe: Some("demo".into()),
                    expected_safe: Some(safe),
                    expected_revision: before["draft"]["revision"].as_str().map(str::to_string),
                    values,
                }))
                .await
                .unwrap(),
        );
        assert_eq!(
            after["legacy_amounts_not_sent"],
            serde_json::json!(["guardian_amount"]),
            "{after}"
        );
    }

    #[test]
    fn only_rows_that_exist_move_the_legacy_amounts() {
        let op = Address::repeat_byte(0x11);
        let mut values = gas::defaults("mainnet").unwrap();
        let guardian_default = values.guardian_amount.clone();
        values.recipients = Some(vec![GasRecipient {
            recipient: op.to_checksum(None),
            amount: "0.004".into(),
        }]);
        gas::sync_legacy_amounts(&mut values, Some(op), Some(Address::repeat_byte(0x22)));
        assert_eq!(values.operator_amount, "0.004");
        assert_eq!(values.guardian_amount, guardian_default);
        // No recipient rows: the legacy pair IS the amounts and is untouched.
        let mut pair = gas::defaults("mainnet").unwrap();
        let untouched = pair.clone();
        gas::sync_legacy_amounts(&mut pair, Some(op), None);
        assert_eq!(pair, untouched);
    }
}

#[cfg(all(test, feature = "write"))]
mod guardian_plan_id_tests {
    use super::*;

    /// Without a plan_id, the refusal says which tool gives it.
    #[test]
    fn a_missing_plan_id_says_where_it_comes_from() {
        let mut args = OperatorGuardianFundingArgs {
            identity: crate::watchdog_settings::Identity {
                safe: "demo".into(),
                expected_safe: alloy::primitives::Address::ZERO,
                expected_chain_id: 1,
            },
            plan_id: None,
        };
        let refused = args.plan().unwrap_err();
        assert!(
            refused
                .message
                .contains("prepare_operator_guardian_funding"),
            "{refused:?}"
        );
        assert_eq!(refused.data.unwrap()["code"], "plan_id_missing");
        args.plan_id = Some(alloy::primitives::B256::ZERO);
        assert_eq!(args.plan().unwrap(), alloy::primitives::B256::ZERO);
    }
}
