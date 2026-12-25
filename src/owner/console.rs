//! Owner Console dispatch: every action is the same `#[tool]` method MCP
//! serves. [`console_actions!`] emits enum and table from one list so a
//! variant cannot exist without a row.

use rmcp::{handler::server::wrapper::Parameters, model::CallToolResult};
use serde_json::Value;

use crate::heap_future::HeapFuture;
use crate::tools::Service;

/// One console action: the URL segment it answers to and the MCP tool it IS.
pub struct ActionRow {
    pub action: ConsoleAction,
    /// URL segment: `POST /api/console/<name>`. Kept equal to the tool name
    /// where nothing argues otherwise, so a reader of either surface can find
    /// the other by grep.
    pub name: &'static str,
    /// The MCP tool this action calls — must appear in `Service::tool_names`
    /// (asserted by the structural parity test).
    pub mcp_tool: &'static str,
}

macro_rules! console_actions {
    ($( $variant:ident { name: $name:literal, mcp_tool: $tool:literal } ),* $(,)?) => {
        /// The console's actions. Generated together with [`CONSOLE_ACTIONS`]
        /// so neither can be extended without the other.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum ConsoleAction { $( $variant ),* }

        /// THE registry both surfaces are tested against. A `static`, not a
        /// `const`: a const slice is re-materialised per use site, so
        /// `row`'s pointer identity (asserted by the parity test) would not
        /// hold across the crate boundary.
        pub static CONSOLE_ACTIONS: &[ActionRow] = &[
            $( ActionRow { action: ConsoleAction::$variant, name: $name, mcp_tool: $tool } ),*
        ];
    };
}

console_actions! {
    HealthCheck { name: "health_check", mcp_tool: "health_check" },
    RecheckNetworkPause { name: "recheck_network_pause", mcp_tool: "recheck_network_pause" },
    AcknowledgeRecovery { name: "acknowledge_recovery_backup", mcp_tool: "acknowledge_recovery_backup" },
    RefreshBridgeOperation { name: "refresh_bridge_operation", mcp_tool: "refresh_bridge_operation" },
    RefreshState { name: "refresh_state", mcp_tool: "refresh_state" },
    SetupFundingBalances { name:"get_setup_funding_balances",mcp_tool:"get_setup_funding_balances" },
    SetupBridgeEligibility { name:"get_setup_bridge_eligibility",mcp_tool:"get_setup_bridge_eligibility" },
    SubscriptionApproval { name:"get_subscription_approval",mcp_tool:"get_subscription_approval" },
    PrepareSubscriptionApproval { name:"prepare_subscription_approval",mcp_tool:"prepare_subscription_approval" },
    ExecuteSubscriptionApproval { name:"execute_subscription_approval",mcp_tool:"execute_subscription_approval" },
    CheckoutReview { name:"get_checkout_review",mcp_tool:"get_checkout_review" },
    CheckoutStatus { name:"get_checkout_status",mcp_tool:"get_checkout_status" },
    PrepareCheckout { name:"prepare_checkout",mcp_tool:"prepare_checkout" },
    FinalizeCheckout { name:"finalize_checkout",mcp_tool:"finalize_checkout" },
    CheckoutExport { name:"get_checkout_export",mcp_tool:"get_checkout_export" },
    RereviewCheckoutSubscription { name:"rereview_checkout_subscription",mcp_tool:"rereview_checkout_subscription" },
    CloseCheckout { name:"close_checkout",mcp_tool:"close_checkout" },
    ReplaceCheckoutReview { name:"replace_checkout_review",mcp_tool:"replace_checkout_review" },
    CheckoutProposal { name:"get_checkout_proposal",mcp_tool:"get_checkout_proposal" },
    ProposeCheckout { name:"propose_checkout",mcp_tool:"propose_checkout" },
    CheckoutDraft { name:"get_checkout_draft",mcp_tool:"get_checkout_draft" },
    UpdateCheckoutDraft { name:"update_checkout_draft",mcp_tool:"update_checkout_draft" },
    // Every change waiting for the owner, local only.
    PendingChanges { name:"get_pending_changes",mcp_tool:"get_pending_changes" },
    // The signed plans beside /api/owner/billing.
    Plans { name:"get_plans",mcp_tool:"get_plans" },
    // The ordered steps for the pending changes.
    ChangePlan { name:"get_change_plan",mcp_tool:"get_change_plan" },
    ProtectionPlan { name:"get_protection_plan",mcp_tool:"get_protection_plan" },
    EnableGuardianProtection { name:"enable_guardian_protection",mcp_tool:"enable_guardian_protection" },
    PrepareOperatorGuardianFunding { name:"prepare_operator_guardian_funding",mcp_tool:"prepare_operator_guardian_funding" },
    OperatorGuardianFundingStatus { name:"get_operator_guardian_funding_status",mcp_tool:"get_operator_guardian_funding_status" },
    ExecuteOperatorGuardianFunding { name:"execute_operator_guardian_funding",mcp_tool:"execute_operator_guardian_funding" },
    WatchdogSettings { name:"get_watchdog_settings",mcp_tool:"get_watchdog_settings" },
    ApplyWatchdogSettings { name:"apply_watchdog_settings",mcp_tool:"apply_watchdog_settings" },
    RestartWatchdog { name:"restart_watchdog",mcp_tool:"restart_watchdog" },
    PrepareWatchdog { name:"prepare_watchdog",mcp_tool:"prepare_watchdog" },
    SimulateReviewedSetup { name:"simulate_reviewed_setup",mcp_tool:"simulate_reviewed_setup" },
    ReviewedBatchStatus { name:"get_reviewed_batch_status",mcp_tool:"get_reviewed_batch_status" },
    // Any owner function, only through review: simulated as the Safe first,
    // then listed by get_reviewed_batch_status beside every other review.
    ProposeOwnerChange { name:"propose_owner_change",mcp_tool:"propose_owner_change" },
    PrepareCoreHypeTopUp { name:"prepare_core_hype_top_up",mcp_tool:"prepare_core_hype_top_up" },
    CoreHypeTopUpStatus { name:"get_core_hype_top_up_status",mcp_tool:"get_core_hype_top_up_status" },
    // Adding a network when the agent's Base wallet is short. The confirm is not an action or
    // a tool: it is the owner route `POST /api/onboarding/base-gas-top-up/confirm`.
    AddNetworkGasCheck { name:"get_add_network_gas_check",mcp_tool:"get_add_network_gas_check" },
    BaseGasTopUpStatus { name:"get_base_gas_top_up_status",mcp_tool:"get_base_gas_top_up_status" },
    AddChainContext { name:"get_add_chain_context",mcp_tool:"get_add_chain_context" },
    SetAsideAddChain { name:"set_aside_add_chain",mcp_tool:"set_aside_add_chain" },
    OnboardingStatus { name: "get_onboarding_status", mcp_tool: "get_onboarding_status" },
    ListOperations   { name: "list_operations",       mcp_tool: "list_operations" },
    ListExecutions   { name: "list_executions",       mcp_tool: "list_executions" },
    GetPortfolio     { name: "get_portfolio",         mcp_tool: "get_portfolio" },
    // The agent's polling pace, also an owner-page action.
    SetRpcUsageMode  { name: "set_rpc_usage_mode", mcp_tool: "set_rpc_usage_mode" },
    GetBalances      { name: "get_balances",          mcp_tool: "get_balances" },
    GetHistory       { name: "get_history",           mcp_tool: "get_history" },
    BillingStatus    { name: "get_billing_status",    mcp_tool: "get_billing_status" },
    ListSafes        { name: "list_safes", mcp_tool: "list_safes" },
    SubscriptionQuote { name: "present_subscription_quote", mcp_tool: "present_subscription_quote" },
    ConfirmSubscription { name: "confirm_subscription", mcp_tool: "confirm_subscription" },
    CheckNow         { name: "check_now", mcp_tool: "check_now" },
    // The page's checkout start, receipts and invoices. The page's own acceptance
    // ("Subscribe and pay") is not a tool: it is the owner route `POST /api/owner/checkout`
    // (owner token, same origin), and the browser then submits straight to the billing service.
    StartCheckout    { name: "start_checkout", mcp_tool: "start_checkout" },
    // Billing's "Country of residence · Change".
    ChangeCountry    { name: "change_country", mcp_tool: "change_country" },
    GetReceipt       { name: "get_receipt", mcp_tool: "get_receipt" },
    RequestInvoice   { name: "request_invoice", mcp_tool: "request_invoice" },
    // An existing Safe into the config: probes, identification, the config write and the
    // hot-reload, all the tool's own.
    ConfigureSafe    { name: "configure_safe",        mcp_tool: "configure_safe" },
    // The answers nobody can derive, kept where the runner reads them.
    ComposeRoot { name:"compose_root",mcp_tool:"compose_root" },
    FinalizeRoot { name:"finalize_root_update",mcp_tool:"finalize_root_update" },
    OwnerExportSetup { name:"use_owner_export_for_setup",mcp_tool:"use_owner_export_for_setup" },
    SafeServiceSetup { name:"use_safe_service_for_setup",mcp_tool:"use_safe_service_for_setup" },
    SelectSetupPackages { name:"select_setup_packages",mcp_tool:"select_setup_packages" },
    // The page's "Prepare again" after a setup was turned down in the Safe app. The tool's own
    // gates: it still refuses a batch that can still run or may have run.
    DiscardSetupBatch { name:"discard_setup_batch",mcp_tool:"discard_setup_batch" },
    FirstAction { name:"get_first_action",mcp_tool:"get_first_action" },
    GetPerpPermissions { name:"get_perp_permissions",mcp_tool:"get_perp_permissions" },
    SearchPerpMarkets { name:"search_perp_markets",mcp_tool:"search_perp_markets" },
    SavePerpMarkets { name:"save_perp_markets",mcp_tool:"save_perp_markets" },
    SkipPerpMarkets { name:"skip_perp_markets",mcp_tool:"skip_perp_markets" },
    GetAllowlist { name:"get_erc20_allowlist",mcp_tool:"get_erc20_allowlist" },
    GetTokenInfo { name:"get_token_info",mcp_tool:"get_token_info" },
    SaveAllowlist { name:"save_erc20_allowlist",mcp_tool:"save_erc20_allowlist" },
    SkipAllowlist { name:"skip_erc20_allowlist",mcp_tool:"skip_erc20_allowlist" },
    GetGasTopUp { name: "get_gas_top_up", mcp_tool: "get_gas_top_up" },
    SaveGasTopUp { name: "save_gas_top_up_draft", mcp_tool: "save_gas_top_up_draft" },
    SkipGasTopUp { name: "skip_gas_top_up", mcp_tool: "skip_gas_top_up" },
    RecordInputs     { name: "record_quick_setup_inputs", mcp_tool: "record_quick_setup_inputs" },
    RecordRpcProfile { name: "record_rpc_profile", mcp_tool: "record_rpc_profile" },
    RecordSurface    { name: "record_onboarding_surface", mcp_tool: "record_onboarding_surface" },
    // Packages: the catalog, one manifest, and install with the audit gate's own refusals;
    // the console never defaults `accept_issues`.
    ListPackages     { name: "list_packages",         mcp_tool: "list_packages" },
    GetPackage       { name: "get_package",           mcp_tool: "get_package" },
    GetCredentialQuote { name: "get_credential_quote", mcp_tool: "get_credential_quote" },
    AcquireCredential { name: "acquire_credential", mcp_tool: "acquire_credential" },
    InstallPackage   { name: "install_package",       mcp_tool: "install_package" },
    // The local removal `removal_needs_no_signature` points to.
    RemovePackage    { name: "remove_package",        mcp_tool: "remove_package" },
    // Owner-added transfer targets (feature-flagged; the tools say the flag state).
    ListOwnerTargets { name: "list_owner_targets",    mcp_tool: "list_owner_targets" },
    AddOwnerTarget   { name: "add_owner_target",      mcp_tool: "add_owner_target" },
    RemoveOwnerTarget{ name: "remove_owner_target",   mcp_tool: "remove_owner_target" },
    // Headless key custody. The passphrase is generated server-side and this route never
    // accepts one. Nothing secret travels outbound either: the response is the same pointer the
    // agent gets; the page delivers the keystore and passphrase through the recovery route, only
    // after a person clicks Copy or Download.
    CreateKeystore   { name: "create_operator_keystore", mcp_tool: "create_operator_keystore" },
    // Whether never-used saved wallets can be set aside. The move is not a console action or a
    // tool: it is the owner route `POST /api/onboarding/set-aside-wallets` (owner token, same origin).
    CheckUnusedWallets { name: "check_unused_wallets", mcp_tool: "check_unused_wallets" },
    // The spending plan. The page reads it and asks Orbit to carry it out; the approval is not
    // an action or a tool: it is the owner route `POST /api/onboarding/funding-plan/approve`
    // (owner token, same origin).
    GetFundingPlan { name: "get_funding_plan", mcp_tool: "get_funding_plan" },
    RunFundingPlan { name: "run_funding_plan", mcp_tool: "run_funding_plan" },
    // The mandate: interview (no answers) and proposal (answers / profile), both call shapes of
    // the one tool. The console never activates: a proposal is signed under Settings → Approvals.
    ProposeMandate   { name: "propose_global_mandate", mcp_tool: "propose_global_mandate" },
    // Setup run/resume; the onboarding batch (download = the tool's raw tx_builder_json); the
    // proposal to the Safe app, by name.
    RunQuickSetup    { name: "run_quick_setup",       mcp_tool: "run_quick_setup" },
    OnboardingBatch  { name: "generate_onboarding_batch", mcp_tool: "generate_onboarding_batch" },
    ProposeBatch     { name: "propose_onboarding_batch", mcp_tool: "propose_onboarding_batch" },
    ProposeReviewedBatch { name: "propose_reviewed_batch", mcp_tool: "propose_reviewed_batch" },
    PresentProposer { name: "present_proposer_registration", mcp_tool: "present_proposer_registration" },
    // The setup batch signed in the owner's wallet on the page; at the Safe's threshold the
    // agent broadcasts it with those signatures and pays the gas (it never signs for anyone).
    PresentBatch { name: "present_batch_for_signing", mcp_tool: "present_batch_for_signing" },
    SubmitBatchSignature { name: "submit_batch_signature", mcp_tool: "submit_batch_signature" },
    SubmitProposer { name: "submit_proposer_signature", mcp_tool: "submit_proposer_signature" },
    // Hyperliquid signer + account settings. The page's Perp markets panels call these: reads
    // first, then the panels' own write steps, each with the tool's own gates.
    HlSignerStatus { name: "get_hyperliquid_signer_status", mcp_tool: "get_hyperliquid_signer_status" },
    HlSignerPrepare { name: "prepare_hyperliquid_signer", mcp_tool: "prepare_hyperliquid_signer" },
    HlAccountSettings { name: "get_hyperliquid_account_settings", mcp_tool: "get_hyperliquid_account_settings" },
    HlAccountPresent { name: "present_hyperliquid_account_action", mcp_tool: "present_hyperliquid_account_action" },
    HlAccountSubmit { name: "submit_hyperliquid_account_signature", mcp_tool: "submit_hyperliquid_account_signature" },
}

impl ConsoleAction {
    /// The table row for this action. Cannot miss: the macro emits one row per
    /// variant, and the structural test asserts pointer identity per row.
    pub fn row(self) -> &'static ActionRow {
        CONSOLE_ACTIONS
            .iter()
            .find(|r| r.action == self)
            .expect("console_actions! emits a row per variant")
    }

    /// Resolve a URL segment. `None` is the handler's 404, which lists the
    /// registry so a caller learns the names from the server, not from memory.
    pub fn from_name(name: &str) -> Option<ConsoleAction> {
        CONSOLE_ACTIONS
            .iter()
            .find(|r| r.name == name)
            .map(|r| r.action)
    }
}

/// The one console route. `{action}` is a [`ActionRow::name`].
pub const CONSOLE_ROUTE: &str = "/api/console/{action}";

/// What a console call produced. Mirrors the two ways a tool declines: `Err(McpError)` (the
/// typed refusal every gate uses) and a `CallToolResult` flagged `is_error` (text only). Both
/// messages travel verbatim so the two surfaces say the same thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleOutcome {
    Ok(Value),
    Refused {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    ToolError {
        message: String,
    },
}

/// The console's body for a tool result marked `isError`. A tool that answers its refusal as
/// JSON with a typed `code` (for example `package_update_required`) keeps that code as
/// `data.code` and its plain `message` is the error. Any other text is the error as it stands.
pub fn tool_error_body(message: &str) -> Value {
    let parsed = serde_json::from_str::<Value>(message).ok();
    match parsed
        .as_ref()
        .and_then(|v| Some((v["code"].as_str()?, v["message"].as_str()?)))
    {
        Some((code, words)) => serde_json::json!({ "error": words, "data": { "code": code } }),
        None => serde_json::json!({ "error": message }),
    }
}

/// Decode the tool's args EXACTLY as the MCP wire does — through rmcp's own
/// `parse_json_object`, so an input-shape refusal ("failed to deserialize
/// parameters: unknown field …") is word-identical on both surfaces. The only
/// console-specific refusal is a non-object body, which the wire cannot even
/// carry (`arguments` is a JSON object by protocol).
fn parse_args<T: serde::de::DeserializeOwned + schemars::JsonSchema + 'static>(
    input: Value,
) -> Result<T, rmcp::ErrorData> {
    match input {
        // The same "every gap at once" answer the MCP wire gives.
        Value::Object(obj) => {
            rmcp::handler::server::tool::parse_json_object(obj.clone()).map_err(|e| {
                let schema = rmcp::handler::server::tool::schema_for_type::<T>();
                // Named against the published schema, as on the wire.
                let (schema, obj) =
                    crate::tools::identity_compat::console_gap_context(&schema, &obj);
                match crate::tools::inputs::name_every_gap(Err(e), Some(&schema), Some(&obj)) {
                    Err(refusal) => refusal,
                    // Unreachable: a refusal is never turned into an answer.
                    Ok(_) => rmcp::ErrorData::invalid_params("these arguments can't be read", None),
                }
            })
        }
        other => Err(rmcp::ErrorData::invalid_params(
            format!(
                "console args must be a JSON object (the tool's arguments), got {}",
                match other {
                    Value::Null => "null",
                    Value::Bool(_) => "a boolean",
                    Value::Number(_) => "a number",
                    Value::String(_) => "a string",
                    Value::Array(_) => "an array",
                    Value::Object(_) => unreachable!("matched above"),
                }
            ),
            None,
        )),
    }
}

/// The tool's text content, parsed. Tools emit JSON as text (`json_pretty` /
/// `to_string`); a tool that ever emits prose is surfaced as `{"text": …}`
/// rather than dropped — the same rule `cli::call_tool` applies.
pub(super) fn unwrap_result(r: Result<CallToolResult, rmcp::ErrorData>) -> ConsoleOutcome {
    match r.map_err(crate::writes::nonce_slot::with_data) {
        Err(e) => ConsoleOutcome::Refused {
            code: e.code.0,
            message: e.message.to_string(),
            data: e.data,
        },
        Ok(res) => {
            let text = res
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.clone()))
                .collect::<Vec<_>>()
                .join("\n");
            if res.is_error == Some(true) {
                return ConsoleOutcome::ToolError { message: text };
            }
            // The page reads what the agent reads: no date later than the end of the paid period.
            let mut v =
                serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({ "text": text }));
            crate::onboard::billing_record::for_people(&mut v);
            ConsoleOutcome::Ok(v)
        }
    }
}

/// Call the tool behind `action` with `input` (the tool's own JSON args) on the running
/// `service`, through the same Safe identity boundary as the MCP wire.
pub async fn console_dispatch(
    service: &Service,
    action: ConsoleAction,
    input: Value,
) -> ConsoleOutcome {
    dispatch_from(service, action, input, false).await
}

/// [`console_dispatch`] for a request from the owner page itself (owner token, same origin).
pub(super) async fn console_dispatch_from_page(
    service: &Service,
    action: ConsoleAction,
    input: Value,
) -> ConsoleOutcome {
    dispatch_from(service, action, input, true).await
}

async fn dispatch_from(
    service: &Service,
    action: ConsoleAction,
    input: Value,
    from_owner_page: bool,
) -> ConsoleOutcome {
    let tool_name = action.row().mcp_tool;
    let args = input.as_object().cloned();
    let outcome = crate::tools::identity_compat::console_call(
        service,
        tool_name,
        input,
        unwrap_result,
        // Each action's future lives on the heap, so the owner page's worker stack holds a
        // pointer, not the largest arm.
        |input| {
            if from_owner_page && action == ConsoleAction::RecordRpcProfile {
                return tool(input, move |a| {
                    service.record_rpc_profile_from_owner_page(a)
                });
            }
            dispatch(service, action, input)
        },
    )
    .await;
    // A connected wallet Orbit can't confirm as the user's is never asked money for.
    let settings = service.settings();
    let hold = |v: &mut Value| {
        crate::onboard::connected_safe::hold_answer(&settings, tool_name, args.as_ref(), v);
    };
    let words = |text: String| {
        let mut v = Value::String(text);
        hold(&mut v);
        v.as_str().unwrap_or_default().to_string()
    };
    match outcome {
        ConsoleOutcome::Ok(mut v) => {
            hold(&mut v);
            ConsoleOutcome::Ok(v)
        }
        ConsoleOutcome::Refused {
            code,
            message,
            mut data,
        } => {
            if let Some(v) = data.as_mut() {
                hold(v);
            }
            ConsoleOutcome::Refused {
                code,
                message: words(message),
                data,
            }
        }
        ConsoleOutcome::ToolError { message } => ConsoleOutcome::ToolError {
            message: words(message),
        },
    }
}

/// Home's portfolio opens fast; the Portfolio page is where a fresh read happens.
///
/// Nothing refreshes the readings in the background, so Home asks for them the way the agent
/// does (a reading older than the usage mode's cadence is read again,
/// [`crate::portfolio::on_demand_window_s`]), for as long as one Safe's read may take
/// ([`super::needs_sources::OWNER_READ_TIMEOUT`]). A read that takes longer goes on by itself,
/// and Home shows the saved readings meanwhile.
pub(crate) async fn home_portfolio(service: &Service) -> Option<Value> {
    home_portfolio_within(service, super::needs_sources::OWNER_READ_TIMEOUT).await
}

pub(crate) async fn home_portfolio_within(
    service: &Service,
    bound: std::time::Duration,
) -> Option<Value> {
    let ask = |saved_only: bool| crate::tools::GetPortfolioArgs {
        machine: Some("*".into()),
        fresh: false,
        tokens: None,
        saved_only,
        detail: None,
    };
    let svc = service.clone();
    let args = ask(false);
    let read = tokio::spawn(async move {
        match unwrap_result(svc.get_portfolio(Parameters(args)).await) {
            ConsoleOutcome::Ok(v) => Some(v),
            _ => None,
        }
    });
    if let Ok(Ok(Some(v))) = tokio::time::timeout(bound, read).await {
        return Some(v);
    }
    match unwrap_result(service.get_portfolio(Parameters(ask(true))).await) {
        ConsoleOutcome::Ok(v) => Some(v),
        _ => None,
    }
}

/// One console action on the heap: its arguments are parsed inside the boxed future, and the
/// tool's own future is boxed too, so the match in [`dispatch`] holds one pointer per arm
/// rather than a poll frame slot for every arm's arguments and future.
fn tool<'a, A, Fut>(
    input: Value,
    call: impl FnOnce(A) -> Fut + Send + 'a,
) -> HeapFuture<'a, ConsoleOutcome>
where
    A: serde::de::DeserializeOwned + schemars::JsonSchema + Send + 'static,
    Fut: std::future::Future<Output = Result<CallToolResult, rmcp::ErrorData>> + Send + 'a,
{
    Box::pin(async move {
        match parse_args::<A>(input) {
            Ok(a) => unwrap_result(crate::heap_future::on_heap(move || call(a)).await),
            Err(e) => unwrap_result(Err(e)),
        }
    })
}

/// Exhaustive over [`ConsoleAction`] by construction. Each arm returns its
/// action's future on the heap, unawaited; [`console_dispatch`] awaits it.
fn dispatch(
    service: &Service,
    action: ConsoleAction,
    input: Value,
) -> HeapFuture<'_, ConsoleOutcome> {
    match action {
        ConsoleAction::SetRpcUsageMode => {
            tool(input, move |a| service.set_rpc_usage_mode(Parameters(a)))
        }
        ConsoleAction::HealthCheck => tool(input, move |a| service.health_check(Parameters(a))),
        ConsoleAction::RecheckNetworkPause => {
            tool(input, move |a| service.recheck_network_pause(Parameters(a)))
        }
        ConsoleAction::AcknowledgeRecovery => tool(input, move |a| {
            service.acknowledge_recovery_backup(Parameters(a))
        }),
        ConsoleAction::RefreshBridgeOperation => tool(input, move |a| {
            service.refresh_bridge_operation(Parameters(a))
        }),
        ConsoleAction::SetupFundingBalances => tool(input, move |a| {
            service.get_setup_funding_balances(Parameters(a))
        }),
        ConsoleAction::SetupBridgeEligibility => tool(input, move |a| {
            service.get_setup_bridge_eligibility(Parameters(a))
        }),
        ConsoleAction::SubscriptionApproval => tool(input, move |a| {
            service.get_subscription_approval(Parameters(a))
        }),
        ConsoleAction::PrepareSubscriptionApproval => tool(input, move |a| {
            service.prepare_subscription_approval(Parameters(a))
        }),
        ConsoleAction::ExecuteSubscriptionApproval => tool(input, move |a| {
            service.execute_subscription_approval(Parameters(a))
        }),
        ConsoleAction::CheckoutReview => {
            tool(input, move |a| service.get_checkout_review(Parameters(a)))
        }
        ConsoleAction::CheckoutStatus => {
            tool(input, move |a| service.get_checkout_status(Parameters(a)))
        }
        ConsoleAction::PrepareCheckout => {
            tool(input, move |a| service.prepare_checkout(Parameters(a)))
        }
        ConsoleAction::FinalizeCheckout => {
            tool(input, move |a| service.finalize_checkout(Parameters(a)))
        }
        ConsoleAction::CheckoutExport => {
            tool(input, move |a| service.get_checkout_export(Parameters(a)))
        }
        ConsoleAction::RereviewCheckoutSubscription => tool(input, move |a| {
            service.rereview_checkout_subscription(Parameters(a))
        }),
        ConsoleAction::CloseCheckout => tool(input, move |a| service.close_checkout(Parameters(a))),
        ConsoleAction::ReplaceCheckoutReview => tool(input, move |a| {
            service.replace_checkout_review(Parameters(a))
        }),
        ConsoleAction::CheckoutProposal => {
            tool(input, move |a| service.get_checkout_proposal(Parameters(a)))
        }
        ConsoleAction::ProposeCheckout => {
            tool(input, move |a| service.propose_checkout(Parameters(a)))
        }
        ConsoleAction::CheckoutDraft => {
            tool(input, move |a| service.get_checkout_draft(Parameters(a)))
        }
        ConsoleAction::UpdateCheckoutDraft => {
            tool(input, move |a| service.update_checkout_draft(Parameters(a)))
        }
        ConsoleAction::PendingChanges => {
            tool(input, move |a| service.get_pending_changes(Parameters(a)))
        }
        ConsoleAction::Plans => tool(input, move |a| service.get_plans(Parameters(a))),
        ConsoleAction::ChangePlan => tool(input, move |a| service.get_change_plan(Parameters(a))),
        ConsoleAction::ProtectionPlan => {
            tool(input, move |a| service.get_protection_plan(Parameters(a)))
        }
        ConsoleAction::EnableGuardianProtection => tool(input, move |a| {
            service.enable_guardian_protection(Parameters(a))
        }),
        ConsoleAction::PrepareOperatorGuardianFunding => tool(input, move |a| {
            service.prepare_operator_guardian_funding(Parameters(a))
        }),
        ConsoleAction::OperatorGuardianFundingStatus => tool(input, move |a| {
            service.get_operator_guardian_funding_status(Parameters(a))
        }),
        ConsoleAction::ExecuteOperatorGuardianFunding => tool(input, move |a| {
            service.execute_operator_guardian_funding(Parameters(a))
        }),
        ConsoleAction::WatchdogSettings => {
            tool(input, move |a| service.get_watchdog_settings(Parameters(a)))
        }
        ConsoleAction::ApplyWatchdogSettings => tool(input, move |a| {
            service.apply_watchdog_settings(Parameters(a))
        }),
        ConsoleAction::RestartWatchdog => {
            tool(input, move |a| service.restart_watchdog(Parameters(a)))
        }
        ConsoleAction::PrepareWatchdog => {
            // Bounded: a watchdog that stopped answering ends as a not_answering answer the page
            // shows, instead of holding the request open.
            tool(input, move |a| service.prepare_watchdog_or_not_answering(a))
        }
        ConsoleAction::SimulateReviewedSetup => tool(input, move |a| {
            service.simulate_reviewed_setup(Parameters(a))
        }),
        ConsoleAction::PrepareCoreHypeTopUp => tool(input, move |a| {
            service.prepare_core_hype_top_up(Parameters(a))
        }),
        ConsoleAction::CoreHypeTopUpStatus => tool(input, move |a| {
            service.get_core_hype_top_up_status(Parameters(a))
        }),
        ConsoleAction::AddNetworkGasCheck => tool(input, move |a| {
            service.get_add_network_gas_check(Parameters(a))
        }),
        ConsoleAction::BaseGasTopUpStatus => tool(input, move |a| {
            service.get_base_gas_top_up_status(Parameters(a))
        }),
        ConsoleAction::ReviewedBatchStatus => tool(input, move |a| {
            service.get_reviewed_batch_status(Parameters(a))
        }),
        ConsoleAction::ProposeOwnerChange => {
            tool(input, move |a| service.propose_owner_change(Parameters(a)))
        }
        ConsoleAction::AddChainContext => {
            tool(input, move |a| service.get_add_chain_context(Parameters(a)))
        }
        ConsoleAction::RefreshState => tool(input, move |a| service.refresh_state(Parameters(a))),
        ConsoleAction::OnboardingStatus => tool(input, move |a| async move {
            service.setup_fee_on_page(service.get_onboarding_status(Parameters(a)).await)
        }),
        ConsoleAction::ListOperations => {
            tool(input, move |a| service.list_operations(Parameters(a)))
        }
        ConsoleAction::ListExecutions => {
            tool(input, move |a| service.list_executions(Parameters(a)))
        }
        ConsoleAction::GetPortfolio => tool(input, move |a| service.get_portfolio(Parameters(a))),
        ConsoleAction::GetBalances => tool(input, move |a| service.get_balances(Parameters(a))),
        ConsoleAction::GetHistory => tool(input, move |a| service.get_history(Parameters(a))),
        ConsoleAction::BillingStatus => {
            tool(input, move |a| service.get_billing_status(Parameters(a)))
        }
        // The owner page keeps the placeholder's zero string: it tells the
        // placeholder apart by it (`Service::safe_list`).
        ConsoleAction::ListSafes => tool(input, move |crate::tools::EmptyArgs {}| async move {
            Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                crate::tools::json_pretty(&service.safe_list(false)),
            )]))
        }),
        ConsoleAction::SubscriptionQuote => tool(input, move |a| {
            service.present_subscription_quote(Parameters(a))
        }),
        ConsoleAction::ConfirmSubscription => {
            tool(input, move |a| service.confirm_subscription(Parameters(a)))
        }
        ConsoleAction::CheckNow => tool(input, move |a| service.check_now(Parameters(a))),
        ConsoleAction::StartCheckout => tool(input, move |a| service.start_checkout(Parameters(a))),
        ConsoleAction::ChangeCountry => tool(input, move |a| service.change_country(Parameters(a))),
        ConsoleAction::GetReceipt => tool(input, move |a| service.get_receipt(Parameters(a))),
        ConsoleAction::RequestInvoice => {
            tool(input, move |a| service.request_invoice(Parameters(a)))
        }
        ConsoleAction::ConfigureSafe => tool(input, move |a| service.configure_safe(Parameters(a))),
        ConsoleAction::ComposeRoot => tool(input, move |a| service.compose_root(Parameters(a))),
        ConsoleAction::FinalizeRoot => {
            tool(input, move |a| service.finalize_root_update(Parameters(a)))
        }
        ConsoleAction::OwnerExportSetup => tool(input, move |a| {
            service.use_owner_export_for_setup(Parameters(a))
        }),
        ConsoleAction::SafeServiceSetup => tool(input, move |a| {
            service.use_safe_service_for_setup(Parameters(a))
        }),
        ConsoleAction::SelectSetupPackages => {
            tool(input, move |a| service.select_setup_packages(Parameters(a)))
        }
        ConsoleAction::DiscardSetupBatch => {
            tool(input, move |a| service.discard_setup_batch(Parameters(a)))
        }
        ConsoleAction::FirstAction => tool(input, move |a| service.get_first_action(Parameters(a))),
        ConsoleAction::SearchPerpMarkets => {
            tool(input, move |a| service.search_perp_markets(Parameters(a)))
        }
        ConsoleAction::SavePerpMarkets => {
            tool(input, move |a| service.save_perp_markets(Parameters(a)))
        }
        ConsoleAction::SkipPerpMarkets => {
            tool(input, move |a| service.skip_perp_markets_from_owner_page(a))
        }
        ConsoleAction::GetPerpPermissions => {
            tool(input, move |a| service.get_perp_permissions(Parameters(a)))
        }
        ConsoleAction::GetAllowlist => {
            tool(input, move |a| service.get_erc20_allowlist(Parameters(a)))
        }
        ConsoleAction::SetAsideAddChain => {
            tool(input, move |a| service.set_aside_add_chain(Parameters(a)))
        }
        ConsoleAction::GetTokenInfo => tool(input, move |a| service.get_token_info(Parameters(a))),
        ConsoleAction::SaveAllowlist => {
            tool(input, move |a| service.save_erc20_allowlist(Parameters(a)))
        }
        ConsoleAction::SkipAllowlist => {
            tool(input, move |a| service.skip_erc20_allowlist(Parameters(a)))
        }
        ConsoleAction::GetGasTopUp => tool(input, move |a| service.get_gas_top_up(Parameters(a))),
        ConsoleAction::SaveGasTopUp => {
            tool(input, move |a| service.save_gas_top_up_draft(Parameters(a)))
        }
        ConsoleAction::SkipGasTopUp => tool(input, move |a| service.skip_gas_top_up(Parameters(a))),
        ConsoleAction::RecordInputs => tool(input, move |a| {
            service.record_quick_setup_inputs(Parameters(a))
        }),
        ConsoleAction::RecordRpcProfile => {
            tool(input, move |a| service.record_rpc_profile(Parameters(a)))
        }
        ConsoleAction::RecordSurface => tool(input, move |a| {
            service.record_onboarding_surface(Parameters(a))
        }),
        ConsoleAction::ListPackages => tool(input, move |a| service.list_packages(Parameters(a))),
        ConsoleAction::GetPackage => tool(input, move |a| service.get_package(Parameters(a))),
        ConsoleAction::GetCredentialQuote => {
            tool(input, move |a| service.get_credential_quote(Parameters(a)))
        }
        ConsoleAction::AcquireCredential => {
            tool(input, move |a| service.acquire_credential(Parameters(a)))
        }
        ConsoleAction::InstallPackage => tool(input, move |a| {
            service.install_package_with_credential_policy(a)
        }),
        ConsoleAction::RemovePackage => {
            tool(input, move |a| service.remove_package_from_owner_page(a))
        }
        ConsoleAction::ListOwnerTargets => {
            tool(input, move |a| service.list_owner_targets(Parameters(a)))
        }
        ConsoleAction::AddOwnerTarget => {
            tool(input, move |a| service.add_owner_target(Parameters(a)))
        }
        ConsoleAction::RemoveOwnerTarget => {
            tool(input, move |a| service.remove_owner_target(Parameters(a)))
        }
        // Nothing secret is pushed: the response is the agent's pointer. The pair is pulled only
        // by the recovery route, on a person's click.
        ConsoleAction::CreateKeystore => tool(input, move |a| {
            service.create_operator_keystore(Parameters(a))
        }),
        ConsoleAction::CheckUnusedWallets => {
            tool(input, move |a| service.check_unused_wallets(Parameters(a)))
        }
        // `{"existing_only": true}` is the page's waiting screen: it reads the saved plan and
        // never makes one. Any other input is the tool's own call.
        ConsoleAction::GetFundingPlan if input.get("existing_only") == Some(&Value::Bool(true)) => {
            Box::pin(async move { unwrap_result(service.get_funding_plan_existing()) })
        }
        ConsoleAction::GetFundingPlan => {
            tool(input, move |a| service.get_funding_plan(Parameters(a)))
        }
        ConsoleAction::RunFundingPlan => {
            tool(input, move |a| service.run_funding_plan(Parameters(a)))
        }
        ConsoleAction::ProposeMandate => {
            tool(input, move |a| service.propose_owner_mandate(Parameters(a)))
        }
        ConsoleAction::RunQuickSetup => tool(input, move |a| async move {
            let done = service.run_quick_setup_to_completion(Parameters(a)).await;
            service.setup_fee_on_page(done)
        }),
        ConsoleAction::OnboardingBatch => tool(input, move |a| {
            service.generate_onboarding_batch(Parameters(a))
        }),
        ConsoleAction::PresentBatch => tool(input, move |a| {
            service.present_batch_for_signing(Parameters(a))
        }),
        ConsoleAction::SubmitBatchSignature => tool(input, move |a| {
            service.submit_batch_signature(Parameters(a))
        }),
        ConsoleAction::ProposeBatch => tool(input, move |a| {
            service.propose_onboarding_batch(Parameters(a))
        }),
        ConsoleAction::ProposeReviewedBatch => tool(input, move |a| {
            service.propose_reviewed_batch(Parameters(a))
        }),
        ConsoleAction::PresentProposer => tool(input, move |a| {
            service.present_proposer_registration(Parameters(a))
        }),
        ConsoleAction::SubmitProposer => tool(input, move |a| {
            service.submit_proposer_signature(Parameters(a))
        }),
        ConsoleAction::HlSignerStatus => tool(input, move |a| {
            service.get_hyperliquid_signer_status(Parameters(a))
        }),
        ConsoleAction::HlSignerPrepare => tool(input, move |a| {
            service.prepare_hyperliquid_signer(Parameters(a))
        }),
        ConsoleAction::HlAccountSettings => tool(input, move |a| {
            service.get_hyperliquid_account_settings(Parameters(a))
        }),
        ConsoleAction::HlAccountPresent => tool(input, move |a| {
            service.present_hyperliquid_account_action(Parameters(a))
        }),
        ConsoleAction::HlAccountSubmit => tool(input, move |a| {
            service.submit_hyperliquid_account_signature(Parameters(a))
        }),
    }
}

#[cfg(test)]
#[path = "page_setup_steps_tests.rs"]
mod page_setup_steps_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_json_text_result_is_handed_back_as_json_and_prose_as_text() {
        let json = CallToolResult::success(vec![rmcp::model::Content::text("{\"a\":1}")]);
        assert_eq!(
            unwrap_result(Ok(json)),
            ConsoleOutcome::Ok(serde_json::json!({"a": 1}))
        );
        let prose = CallToolResult::success(vec![rmcp::model::Content::text("hello")]);
        assert_eq!(
            unwrap_result(Ok(prose)),
            ConsoleOutcome::Ok(serde_json::json!({"text": "hello"}))
        );
    }

    #[test]
    fn a_refusal_keeps_its_code_and_its_exact_words() {
        let metadata =
            serde_json::json!({"safe":"demo","retryable":true,"code":"inventory_unavailable"});
        let e = rmcp::ErrorData::invalid_params("REFUSED: exact words", Some(metadata.clone()));
        assert_eq!(
            unwrap_result(Err(e)),
            ConsoleOutcome::Refused {
                code: -32602,
                message: "REFUSED: exact words".into(),
                data: Some(metadata)
            }
        );
        let flagged = CallToolResult::error(vec![rmcp::model::Content::text("tool said no")]);
        assert_eq!(
            unwrap_result(Ok(flagged)),
            ConsoleOutcome::ToolError {
                message: "tool said no".into()
            }
        );
    }

    /// A watchdog start that never answers (stopped or hung watchdog) no longer holds the page's
    /// Start request open: past the limit it answers not_answering, as a normal answer.
    #[tokio::test]
    async fn prepare_watchdog_from_the_page_answers_when_the_watchdog_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let _hang = crate::tools::HungWatchdogForTest::new(service.state_dir());
        let input = serde_json::json!({"safe":"demo","expected_chain_id":1});
        let outcome = tokio::time::timeout(
            crate::tools::WATCHDOG_START_WITHIN_FOR_TEST * 20,
            dispatch(&service, ConsoleAction::PrepareWatchdog, input),
        )
        .await
        .expect("the page's Start must answer within the limit");
        let ConsoleOutcome::Ok(value) = outcome else {
            panic!("a normal answer, not {outcome:?}");
        };
        assert_eq!(value["status"], "not_answering", "{value}");
        assert_eq!(value["next_action"]["tool"], "prepare_watchdog", "{value}");
    }

    #[test]
    fn unknown_names_do_not_resolve_and_known_ones_round_trip() {
        assert_eq!(
            ConsoleAction::from_name("get_history"),
            Some(ConsoleAction::GetHistory)
        );
        assert_eq!(ConsoleAction::from_name("history"), None);
        for row in CONSOLE_ACTIONS {
            assert!(std::ptr::eq(row.action.row(), row));
        }
    }
}
