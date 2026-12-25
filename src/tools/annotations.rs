//! What each tool does to the world, as MCP tool annotations.
//!
//! A client reads `readOnlyHint` to decide what it may call without asking, so
//! a wrong `true` here is a real hazard while a missing one costs only a
//! prompt. Every tool is therefore listed explicitly and the test below fails
//! the build for one that is not, rather than inferring from description
//! prefixes, which are free text.

use rmcp::model::ToolAnnotations;

/// What a call does to the world.
///
/// The line: a call is a Read when it neither signs, nor moves value, nor
/// leaves behind anything a LATER call consumes as authorization or input.
/// Everything else follows from that.
///
/// - Caching what you read is reading. `get_portfolio` memoizes a snapshot and
///   `verify_setup` stages a union directory it consumes inside the same call.
/// - Reconciling an observed fact into the ledger is reading.
///   `refresh_bridge_operation` and `get_billing_status --refresh_index` write
///   a row, and the thing they write down is the chain's, not a decision of
///   theirs -- the authorization they record was already given.
/// - Transpiling and discarding is reading. `audit_package` compiles a package
///   to see whether it composes and keeps none of it.
/// - Minting a capability is NOT. `get_swap_quote` and `get_first_action` both
///   return a live quote_id that `execute_action` will honour.
/// - Writing an artifact another tool reads is NOT. `export_module_state`
///   leaves a versioned snapshot under the state dir for the migration tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Observes. Changes nothing, here or anywhere.
    Read,
    /// Observes, and only this host: no chain, no service, no curator.
    ReadLocal,
    /// Writes local state, and repeating it may write again.
    LocalWrite,
    /// Writes local state, and repeating it with the same arguments lands the
    /// same state — a retry after a dropped response is free.
    LocalSettle,
    /// Overwrites or removes local state.
    LocalReplace,
    /// Signs, broadcasts, or hands something to a service that will. The class
    /// a client must never auto-approve.
    Broadcast,
}

impl Effect {
    pub fn annotations(self) -> ToolAnnotations {
        let a = ToolAnnotations::new();
        match self {
            Self::Read => a.read_only(true),
            Self::ReadLocal => a.read_only(true).open_world(false),
            Self::LocalWrite => a.read_only(false).destructive(false).idempotent(false),
            Self::LocalSettle => a.read_only(false).destructive(false).idempotent(true),
            Self::LocalReplace => a.read_only(false).destructive(true).idempotent(true),
            Self::Broadcast => a.read_only(false).destructive(true).idempotent(false),
        }
    }
}

use Effect::{Broadcast, LocalReplace, LocalSettle, LocalWrite, Read, ReadLocal};

/// Every tool this build can register, and what it does.
///
/// Sorted by name so a diff reads. `Broadcast` is the entry to get right: it
/// covers signing and posting, not only `eth_sendRawTransaction`, because a
/// signature handed to the Safe transaction service or to Hyperliquid is just
/// as irreversible as one this host broadcasts itself.
pub const EFFECTS: &[(&str, Effect)] = &[
    ("acknowledge_recovery_backup", LocalSettle),
    ("acquire_credential", Broadcast),
    ("add_owner_target", LocalSettle),
    ("add_swapper_mapping", LocalSettle),
    ("apply_hyperliquid_account_change", Broadcast),
    ("apply_watchdog_settings", LocalReplace),
    ("audit_package", Read),
    ("cancel_protection", Broadcast),
    ("cancel_unresolved_send", Broadcast),
    // A country update for the current plan (billing records it).
    ("change_country", LocalWrite),
    // Saved readings and local records; it changes nothing. A token given by symbol may be looked up.
    ("check_move", Read),
    ("check_now", Broadcast),
    // check_root, get_cctp_attestation, get_module_events, get_module_state,
    // get_proof and list_owner_functions are makinax_surface::ALLOW.
    ("check_root", Read),
    // Reads every saved wallet on every configured network.
    ("check_unused_wallets", Read),
    // The page's Clear from chat, on the owner's word.
    ("checkout_link", LocalWrite),
    ("clear_failed_operation", LocalSettle),
    ("close_checkout", LocalReplace),
    ("complete_migration", LocalReplace),
    ("compose_root", LocalWrite),
    // DIA-3421: where a Safe's guardian is kept; may make the guardian key here.
    ("configure_guardian", LocalReplace),
    ("configure_safe", LocalReplace),
    ("confirm_subscription", LocalSettle),
    ("create_operator_keystore", LocalWrite),
    ("defer_recovery_backup", LocalSettle),
    ("discard_setup_batch", LocalReplace),
    ("enable_guardian_protection", Broadcast),
    ("execute_action", Broadcast),
    ("execute_operator_guardian_funding", Broadcast),
    ("execute_subscription_approval", Broadcast),
    // Not a read either: it writes a versioned snapshot under
    // <state dir>/migrations.
    ("export_module_state", LocalWrite),
    ("finalize_checkout", LocalReplace),
    ("finalize_root_update", LocalReplace),
    ("fund_guardian", Broadcast),
    ("generate_migration", LocalWrite),
    ("generate_onboarding_batch", LocalWrite),
    ("get_add_chain_context", ReadLocal),
    ("get_add_network_gas_check", Read),
    ("get_balances", Read),
    ("get_base_gas_top_up_status", Read),
    ("get_billing_status", Read),
    ("get_cctp_attestation", Read),
    // The existing gates' own reads (chain, curator, Safe app).
    // Like get_checkout_status it may record that a checkout ran (a fact
    // reconciled, not a decision).
    ("get_change_plan", Read),
    ("get_checkout_draft", ReadLocal),
    ("get_checkout_export", Read),
    ("get_checkout_proposal", Read),
    ("get_checkout_review", ReadLocal),
    ("get_checkout_status", Read),
    ("get_confirmation", ReadLocal),
    ("get_context", ReadLocal),
    ("get_core_hype_top_up_status", Read),
    ("get_credential_quote", LocalWrite),
    ("get_erc20_allowlist", Read),
    // Mints a live quote_id, exactly as get_swap_quote does -- the line is
    // that a read which only memoizes what it read is still a read, and a read
    // which mints a capability another tool will honour is not.
    ("get_first_action", LocalWrite),
    // Saves the plan it makes; sends nothing.
    ("get_funding_plan", LocalWrite),
    ("get_gas_send_status", Read),
    ("get_gas_top_up", Read),
    ("get_guide", ReadLocal),
    ("get_history", ReadLocal),
    ("get_hyperliquid_account_settings", Read),
    ("get_hyperliquid_signer_status", Read),
    ("get_mandate_interview", Read),
    ("get_market_context", Read),
    ("get_module_events", Read),
    ("get_module_state", Read),
    ("get_onboarding_status", Read),
    ("get_operator_guardian_funding_status", Read),
    ("get_oracle_price", Read),
    ("get_package", Read),
    ("get_package_prices", ReadLocal),
    // Local records only.
    ("get_pending_changes", ReadLocal),
    // Public Hyperliquid market data; never a policy input.
    ("get_perp_market_data", Read),
    ("get_perp_permissions", Read),
    // The plan layout read (catalog fetch, no state change).
    ("get_plan_layout", Read),
    // Catalog fetch plus the passive billing read; no state change.
    ("get_plans", Read),
    ("get_portfolio", Read),
    ("get_position_value", Read),
    // Reads the loaded rootfile only.
    ("get_proof", ReadLocal),
    ("get_protection_plan", LocalWrite),
    ("get_quick_setup_run", ReadLocal),
    ("get_receipt", Read),
    ("get_reviewed_batch_status", Read),
    ("get_setup_bridge_eligibility", Read),
    ("get_setup_funding_balances", Read),
    // How a stop-loss exits now, and where its allowance comes from.
    ("get_stop_loss_slippage", ReadLocal),
    ("get_subscription_approval", ReadLocal),
    // Not a read: it mints a quote_id the pipeline will honour.
    ("get_swap_quote", LocalWrite),
    ("get_token_info", Read),
    ("get_watchdog_settings", ReadLocal),
    ("health_check", Read),
    ("install_package", LocalSettle),
    ("list_actions", ReadLocal),
    ("list_executions", ReadLocal),
    ("list_incomplete_operations", ReadLocal),
    ("list_known_positions", Read),
    ("list_operations", ReadLocal),
    // A fixed list compiled into the server.
    ("list_owner_functions", ReadLocal),
    ("list_owner_targets", ReadLocal),
    ("list_packages", Read),
    ("list_safes", ReadLocal),
    ("open_owner_wizard", LocalWrite),
    ("open_tools", LocalSettle),
    // Review LOW 16: approving a review runs the action, and the guardian gas return sends.
    ("owner_signed_step", Broadcast),
    ("package_health", Read),
    ("portal_link", LocalWrite),
    ("portal_pairings", LocalWrite),
    ("prepare_checkout", LocalWrite),
    ("prepare_core_hype_top_up", LocalWrite),
    ("prepare_gas_return", LocalWrite),
    ("prepare_gas_route", LocalWrite),
    ("prepare_hyperliquid_signer", LocalWrite),
    // One owner batch, prepared and simulated; the owner executes it.
    ("prepare_hyperliquid_signer_removal", LocalWrite),
    ("prepare_operator_guardian_funding", LocalWrite),
    // Reads Hyperliquid's market list and returns a call; it mints no
    // id and leaves nothing a later call consumes.
    ("prepare_perp_order", Read),
    ("prepare_subscription_approval", LocalWrite),
    ("prepare_watchdog", LocalWrite),
    ("present_batch_for_signing", LocalWrite),
    // The spending plan as the message an owner signs; approves nothing.
    ("present_funding_plan_for_signing", LocalWrite),
    ("present_hyperliquid_account_action", LocalWrite),
    ("present_mandate_for_signing", LocalWrite),
    // The move as the message an owner signs; changes nothing.
    ("present_plan_move_for_signing", LocalWrite),
    ("present_proposer_registration", LocalWrite),
    // The plan and the limits as one message an owner signs; it
    // may draft a limits proposal, and approves nothing.
    ("present_setup_approval_for_signing", LocalWrite),
    ("present_subscription_quote", LocalWrite),
    ("preview_action", ReadLocal),
    ("propose_checkout", Broadcast),
    ("propose_global_mandate", LocalWrite),
    ("propose_onboarding_batch", Broadcast),
    ("propose_owner_change", LocalWrite),
    ("propose_reviewed_batch", Broadcast),
    ("protect_position", Broadcast),
    ("recheck_network_pause", LocalSettle),
    // Checks the code with the issuer, keeps an accepted one.
    ("record_access_code", LocalSettle),
    ("record_onboarding_surface", LocalSettle),
    ("record_quick_setup_inputs", LocalSettle),
    // The answer to the automatic-renewal offer: a no is kept, a yes proposes
    // the one-row limits revision (nothing is signed or paid here).
    ("record_renewal_choice", LocalWrite),
    ("record_review_outcome", LocalWrite),
    ("record_rpc_profile", LocalReplace),
    ("record_terms_reply", LocalSettle),
    ("record_working_kit_step", LocalSettle),
    ("refresh_bridge_operation", Read),
    ("refresh_state", LocalSettle),
    ("remove_owner_target", LocalReplace),
    ("remove_package", LocalReplace),
    ("renew_subscription", Broadcast),
    ("replace_checkout_review", LocalReplace),
    ("request_invoice", Broadcast),
    ("rereview_checkout_subscription", LocalReplace),
    ("reset_index", LocalReplace),
    ("resolve_operation", LocalWrite),
    ("restart_watchdog", LocalReplace),
    ("routine_check", LocalWrite),
    // Sends a package step the owner's root already approved.
    ("run_activation_steps", Broadcast),
    // Sends only under the spending plan the owner approved.
    ("run_funding_plan", Broadcast),
    ("run_quick_setup", Broadcast),
    ("save_erc20_allowlist", LocalReplace),
    ("save_gas_top_up_draft", LocalReplace),
    ("save_perp_markets", LocalReplace),
    ("search_perp_markets", Read),
    ("select_setup_packages", LocalReplace),
    ("self_update", LocalReplace),
    ("send_prepared_gas", Broadcast),
    ("set_aside_add_chain", LocalReplace),
    ("set_context", LocalSettle),
    ("set_execution_paused", LocalSettle),
    ("set_history_retention", LocalSettle),
    ("set_hyperliquid_agent_stopped", LocalSettle),
    // The agent's polling pace, on the owner's word.
    ("set_rpc_usage_mode", LocalSettle),
    ("set_safe_api_key", LocalReplace),
    // The Safe's display name from chat, on the owner's word.
    ("set_safe_name", LocalReplace),
    // The owner's stop-loss allowance, on the owner's word.
    ("set_stop_loss_slippage", LocalReplace),
    ("simulate_action", LocalWrite),
    ("simulate_reviewed_setup", LocalWrite),
    ("skip_erc20_allowlist", LocalSettle),
    ("skip_gas_top_up", LocalSettle),
    ("skip_perp_markets", LocalSettle),
    // The four step-2 tools all open with VERIFY and all reach the outside
    // world: execTransaction at threshold, the Safe tx-service, Hyperliquid,
    // and mandate activation.
    ("start_checkout", LocalWrite),
    ("submit_batch_signature", Broadcast),
    // An owner signature approves exactly the presented plan, once.
    ("submit_checkout", Broadcast),
    ("submit_funding_plan_signature", LocalWrite),
    ("submit_hyperliquid_account_signature", Broadcast),
    ("submit_mandate_signature", Broadcast),
    // An owner signature installs and stages the move, once.
    ("submit_plan_move_signature", LocalWrite),
    ("submit_proposer_signature", Broadcast),
    // An owner signature activates the limits (as
    // submit_mandate_signature does) and approves the plan, once.
    ("submit_setup_approval_signature", Broadcast),
    ("update_checkout_draft", LocalReplace),
    ("use_owner_export_for_setup", LocalReplace),
    ("use_safe_service_for_setup", LocalReplace),
    ("verify_setup", Read),
    ("what_changed", LocalWrite),
];

/// The annotations for a tool, or `None` for a name not in [`EFFECTS`].
///
/// `None` leaves the tool unannotated, which is the MCP default and claims
/// nothing — the failure mode is a client asking, never a client assuming.
pub fn for_tool(name: &str) -> Option<ToolAnnotations> {
    EFFECTS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, e)| e.annotations())
}
