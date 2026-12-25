//! Read tools: portfolio, history, billing, market context, actions, refresh.
//!
//! Beside the tool Service because every read needs this Service's indexer,
//! packages, credentials, and providers. Types stay in their home modules.

use std::collections::BTreeMap;

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

use crate::chain::module::IMakinaXModule;
use crate::instructions::{builder, library::ActionKind};
use crate::reads::oracle;

use super::value_history;
use super::{
    ActionListEntry, BillingStatusArgs, CheckNowArgs, EmptyArgs, GetBalancesArgs,
    GetConfirmationArgs, GetHistoryArgs, GetMarketContextArgs, GetOraclePriceArgs,
    GetPortfolioArgs, GetPositionValueArgs, IncompleteOpsArgs, ListActionsArgs, ListExecutionsArgs,
    ListOperationsArgs, MachineArg, MachineListEntry, PreviewActionArgs, ResetIndexArgs, Service,
    SetContextArgs, SetHistoryRetentionArgs, SetRpcUsageModeArgs, history_point, json_pretty,
    parse_kind, parse_token_address, parse_ts_arg,
};

fn parse_portfolio_tokens(
    tokens: Option<&[String]>,
) -> Result<Vec<alloy::primitives::Address>, McpError> {
    let Some(tokens) = tokens else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(tokens.len());
    for t in tokens {
        let a = parse_token_address("tokens", t)?;
        if !out.contains(&a) {
            out.push(a);
        }
    }
    Ok(out)
}

/// Connected, confirmed as the user's, and not set up with Orbit.
fn wallet_not_set_up(
    settings: &crate::settings::Settings,
    name: &str,
    cfg: &crate::settings::MachineConfig,
    status: Option<&crate::portfolio::poller::PollStatus>,
) -> bool {
    !crate::onboard::connected_safe::not_confirmed(settings, name)
        && crate::portfolio::poller::not_set_up(settings, status, cfg)
}

/// `global.nav.per_safe[].nav` says the same headline as that Safe's
/// `safes[]` entry and the fleet `global.nav.amount` (Hyperliquid included).
/// The EVM-only figure the roll-up summed stays beside it as `evm_nav`,
/// mirroring `nav.evm_amount`. `headlines` is in the roll-up's own order
/// (the Safes that answered). Display only.
fn per_safe_headlines(global: &mut serde_json::Value, headlines: &[serde_json::Value]) {
    let Some(rows) = global["nav"]["per_safe"].as_array_mut() else {
        return;
    };
    for (row, headline) in rows.iter_mut().zip(headlines) {
        // One row shape: `evm_nav` always; `nav` keeps the
        // EVM figure when no headline was computed.
        row["evm_nav"] = row["nav"].clone();
        if !headline.is_null() {
            row["nav"] = headline.clone();
        }
    }
}

/// How many of an operation's attempts `list_incomplete_operations` shows
/// (the latest ones): a page bound for the answer, not a decision threshold.
const ATTEMPTS_PAGE: usize = 20;

/// A Safe's own read budget in a whole-portfolio read: the background
/// poll's per-Safe bound, so one slow network never stalls the others.
pub(crate) const SAFE_READ_BUDGET_S: u64 = crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S;

/// The one deadline of a whole `get_portfolio` call: the background
/// poll's per-Safe bound. A read that can't finish in that time can't finish
/// as a background poll either, so waiting longer only held the agent's turn.
/// Past it the answer is partial and says so.
pub(crate) const PORTFOLIO_CALL_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(SAFE_READ_BUDGET_S);

/// The error a Safe's read carries when it didn't answer in time.
pub(crate) const SAFE_READ_STALLED: &str =
    "This Safe's network didn't answer in time, so its reading is left out of this answer.";

/// The summary sentence naming the Safes that didn't answer in time.
pub(crate) fn stalled_line(safes: &[String]) -> String {
    format!(
        "{} didn't answer in time, so the totals leave {} out; the other Safes are complete.",
        safes.join(", "),
        if safes.len() == 1 { "it" } else { "them" }
    )
}

/// The plain sentences for a history read that reaches back past
/// what is kept: before the oldest kept reading there is nothing, and before
/// the retention cutoff only one reading a day is kept.
pub(crate) fn history_notes(
    from: i64,
    oldest: Option<i64>,
    thinned_before: Option<i64>,
) -> Vec<String> {
    let day = |t: i64| {
        chrono::DateTime::from_timestamp(t, 0)
            .map(|d| d.format("%-d %B %Y").to_string())
            .unwrap_or_default()
    };
    let mut notes = Vec::new();
    match oldest {
        Some(o) if from < o => notes.push(format!(
            "Orbit's kept history for this Safe starts on {}; there are no readings before it.",
            day(o)
        )),
        None => notes.push("Orbit has no kept readings for this Safe yet.".into()),
        _ => {}
    }
    if let Some(cut) = thinned_before
        && from < cut
    {
        notes.push(format!(
            "Before {}, Orbit keeps one reading a day.",
            day(cut)
        ));
    }
    notes
}

/// The sentence for Orbit's own pause, wherever it is shown.
pub(crate) const AGENT_PAUSED_NOTE: &str = "Your agent is paused: new trades and new positions wait until you resume. Closing or reducing a position still runs.";

/// The pause fields a read carries: `execution_paused` always, and the
/// sentence while paused.
pub(crate) fn add_pause_fields(v: &mut serde_json::Value, paused: Option<bool>) {
    if let Some(obj) = v.as_object_mut() {
        obj.insert("execution_paused".into(), serde_json::json!(paused));
        if paused == Some(true) {
            obj.insert(
                "execution_paused_note".into(),
                serde_json::json!(AGENT_PAUSED_NOTE),
            );
        }
    }
}

/// The portfolio's sentence for a watchdog that stopped.
pub(crate) const PROTECTION_STOPPED_NOTE: &str = "Protection isn't running, for example because this computer restarted, so actions aren't watched for loss. Start it again with prepare_watchdog for each Safe.";

impl Service {
    /// Has Orbit seen this Safe's module with code? A saved reading
    /// (only a successful read of the module writes one) or a discovered
    /// deploy block says so. Local only.
    pub(crate) fn module_seen_created(&self, machine: &str) -> bool {
        crate::portfolio::poller::module_seen_created(&self.inner.indexer.lock().unwrap(), machine)
    }

    /// Orbit's own pause (`set_execution_paused`, or the owner's
    /// Pause), as health_check and get_portfolio show it: `Some(true)`
    /// paused, `Some(false)` running, `None` unreadable.
    pub(crate) fn agent_paused(&self) -> Option<bool> {
        let config_default = self.settings().mcp.execution_paused;
        self.inner
            .indexer
            .lock()
            .ok()
            .and_then(|i| i.execution_paused(config_default).ok())
    }

    /// When a watchdog ran here and is not running now, the one
    /// sentence that says so and how to start it again.
    pub(crate) fn protection_stopped_note(&self) -> Option<String> {
        #[cfg(feature = "write")]
        if let Some(off) = crate::watchdog_autostart::turned_off_words(&self.settings().state_dir())
        {
            return Some(format!(
                "{off}, so actions aren't watched for loss. When the user wants it on again, call prepare_watchdog for each Safe."
            ));
        }
        crate::watchdog_runtime::load(&self.settings().state_dir())
            .filter(crate::watchdog_runtime::Cycle::stopped)
            .map(|_| PROTECTION_STOPPED_NOTE.to_owned())
    }
}

#[tool_router(router = read_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ-ONLY RECONCILIATION. Refresh one pending CCTP bridge. Required arguments: safe, expected_safe, expected_chain_id, operation_id, expected_revision. Copy all five values exactly from the operation's list_operations.bridge_refresh review; never fabricate identity or revision values. Rechecks available source/destination evidence with the existing bounded resolver, persists confirmed status and successful scan progress, and returns the current operation. No claim, signing, transfer, payment or human attestation. Wrong Safe or stale review refuses; timeouts and unavailable evidence preserve uncertainty. A concurrent newer observation is never overwritten."
    )]
    pub(crate) async fn refresh_bridge_operation(
        &self,
        Parameters(args): Parameters<super::bridge_refresh::RefreshBridgeArgs>,
    ) -> Result<CallToolResult, McpError> {
        let value = self
            .refresh_bridge(args)
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::url(&e), None))?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "READ. Lists configured safes with chain, chain_id (the EIP-155 number every expected_chain_id takes), Safe address, module address, and rootfile source. module_pending_in_owner_batch true: the module is created by the owner's setup approval and Orbit has not seen it yet, so module reads answer not yet until the owner executes that batch. not_set_up true: the wallet is connected but not set up with Orbit, so Orbit can't send from it. Without the field that isn't known."
    )]
    pub(crate) async fn list_safes(
        &self,
        _params: Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &self.safe_list(true),
        ))]))
    }

    /// The connected wallets that aren't set up, which every total leaves out. Local only. A Safe
    /// that another name here has set up is in the total.
    pub(crate) fn left_out_wallets(&self) -> Vec<crate::portfolio::left_out::LeftOut> {
        let settings = self.settings();
        let statuses = self.inner.poll_status.lock().unwrap().clone();
        let out = |name: &String, m: &crate::settings::MachineConfig| {
            wallet_not_set_up(&settings, name, m, statuses.get(name))
        };
        let same = |a: &crate::settings::MachineConfig, b: &crate::settings::MachineConfig| {
            a.safe == b.safe
                && crate::chain::chain_id_for(&a.chain) == crate::chain::chain_id_for(&b.chain)
        };
        settings
            .machines
            .iter()
            .filter(|(name, m)| out(name, m))
            .filter(|(_, m)| {
                let mut twins = settings.machines.iter().filter(|(_, o)| same(o, m));
                twins.all(|(n, o)| out(n, o))
            })
            .map(|(name, m)| {
                let look = statuses.get(name).and_then(|s| s.left_out_look.as_ref());
                crate::portfolio::left_out::LeftOut::not_set_up(
                    name,
                    crate::safe_labels::get(&settings.state_dir(), m),
                    m,
                    look,
                )
            })
            .collect()
    }

    /// What Orbit's own records say about transfers without a known outcome, by wallet name.
    pub(crate) fn transfer_checks(
        &self,
    ) -> BTreeMap<String, crate::bridges::transfer_check::TransferCheck> {
        let settings = self.settings();
        let store = self.inner.indexer.lock().unwrap();
        crate::bridges::transfer_check::transfer_checks(&store, &settings)
    }

    /// The `list_safes` rows. `hide_placeholder`: the agent's tool shows no
    /// address for `init`'s zero placeholder and says no Safe is set up yet.
    /// The owner page (`ConsoleAction::ListSafes`) keeps the zero string,
    /// which is how it tells the placeholder apart (`/^0x0{40}$/`).
    pub(crate) fn safe_list(&self, hide_placeholder: bool) -> Vec<MachineListEntry> {
        let settings = self.settings();
        let libraries = self.libraries();
        let state_dir = settings.state_dir();
        let statuses = self.inner.poll_status.lock().unwrap().clone();
        let mut out = Vec::new();
        for (name, m) in &settings.machines {
            let lib = libraries.get(name);
            // Local only, never a chain read, so this list answers
            // whatever the module's state.
            let module_pending_in_owner_batch =
                crate::onboard::quick_setup::module_in_owner_batch(&state_dir, &m.chain, m.module)
                    && !self.module_seen_created(name);
            // No address to copy for a wallet Orbit can't confirm as the user's. The owner page
            // needs it to tell its Safes apart, and hides it itself.
            let not_confirmed = crate::onboard::connected_safe::not_confirmed(&settings, name);
            out.push(MachineListEntry {
                ownership_not_confirmed: not_confirmed,
                not_set_up: wallet_not_set_up(&settings, name, m, statuses.get(name)),
                module_pending_in_owner_batch,
                display_name: crate::safe_labels::get(&settings.state_dir(), m),
                name: name.clone(),
                chain: m.chain.clone(),
                chain_id: crate::chain::chain_id_for(&m.chain),
                safe: (!hide_placeholder
                    || (!crate::onboard::context::is_placeholder(m) && !not_confirmed))
                    .then(|| format!("{:?}", m.safe)),
                safe_note: (hide_placeholder && crate::onboard::context::is_placeholder(m))
                    .then_some(crate::onboard::context::NO_SAFE_YET)
                    .or(not_confirmed.then_some(crate::onboard::connected_safe::NOT_CONFIRMED)),
                module: format!("{:?}", m.module),
                rootfile_source: crate::settings::describe_rootfile(m.rootfile.as_ref()),
                action_count: lib.map(|l| l.count()).unwrap_or(0),
                library_root: lib.map(|l| format!("{:?}", l.root())),
                default_context: m.default_context,
            });
        }
        out
    }

    #[tool(
        description = "READ. Returns the in-memory context (currently sticky default safe). No secrets."
    )]
    pub(crate) async fn get_context(
        &self,
        _params: Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        let ctx = self.inner.context.lock().unwrap().clone();
        let mut body = serde_json::json!({
            "default_machine": ctx.default_machine
        });
        // init's zero placeholder is the default on a fresh install: say no
        // Safe is set up yet, so the name does not read as a Safe.
        if let Some(name) = &ctx.default_machine
            && self
                .settings()
                .machines
                .get(name)
                .is_some_and(crate::onboard::context::is_placeholder)
        {
            body["safe_note"] = serde_json::json!(crate::onboard::context::NO_SAFE_YET);
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }

    #[tool(
        description = "Sets the sticky default safe. Subsequent tool calls that omit `safe` will use this. `mode` is never sticky-defaulted."
    )]
    pub(crate) async fn set_context(
        &self,
        Parameters(args): Parameters<SetContextArgs>,
    ) -> Result<CallToolResult, McpError> {
        let _ = self.machine_cfg(&args.machine)?;
        self.inner.context.lock().unwrap().default_machine = Some(args.machine.clone());
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({ "default_machine": args.machine }),
        ))]))
    }

    #[tool(
        description = "Clears the SQLite position index. Pass `safe` to reset just one safe, or omit to clear all. Index rebuilds from genesis on next read."
    )]
    pub(crate) async fn reset_index(
        &self,
        Parameters(args): Parameters<ResetIndexArgs>,
    ) -> Result<CallToolResult, McpError> {
        let m = args.machine.as_deref();
        self.inner
            .indexer
            .lock()
            .unwrap()
            .reset(m)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({ "reset": m.unwrap_or("all") }),
        ))]))
    }

    #[tool(
        description = "LOCAL SETTING. How long Orbit keeps every portfolio reading before thinning older ones to one a day (the last of each day), so its history file stays small. By default 30 days, a product default the owner chose. Give `days` to change it (0 keeps only one reading a day, even for today), `keep_everything: true` to turn thinning off, or `use_config: true` to follow config.toml again; give nothing to read the current setting. The choice lasts across restarts. Only past portfolio readings are thinned; actions, spending, mandates and on-chain records are never touched. get_history says where kept history starts."
    )]
    pub(crate) async fn set_history_retention(
        &self,
        Parameters(args): Parameters<SetHistoryRetentionArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::indexer::integrity::{RETENTION_FLAG, effective_retention};
        use crate::settings::SnapshotRetention;
        let keep_all = args.keep_everything == Some(true);
        let use_config = args.use_config == Some(true);
        let given = [args.days.is_some(), keep_all, use_config]
            .iter()
            .filter(|b| **b)
            .count();
        if given > 1 {
            return Err(McpError::invalid_params(
                "give one of `days`, `keep_everything` or `use_config`",
                None,
            ));
        }
        let config = self.settings().mcp.snapshot_retention_days;
        let store = self.inner.indexer.lock().unwrap();
        let internal =
            |e: crate::Error| McpError::internal_error(crate::redact::scrub(&e.to_string()), None);
        if let Some(days) = args.days {
            store
                .set_flag(RETENTION_FLAG, &SnapshotRetention::Days(days).to_string())
                .map_err(internal)?;
        } else if keep_all {
            store
                .set_flag(RETENTION_FLAG, &SnapshotRetention::Off.to_string())
                .map_err(internal)?;
        } else if use_config {
            store.clear_flag(RETENTION_FLAG).map_err(internal)?;
        }
        let now = effective_retention(&store, config);
        let from_chat = store.get_flag(RETENTION_FLAG).ok().flatten().is_some();
        drop(store);
        if given == 1 {
            tracing::info!(retention = %now, "history retention set from chat");
        }
        let note = crate::indexer::integrity::retention_note(now);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "full_detail_days": now.days(),
                "keep_everything": now.days().is_none(),
                "source": if from_chat { "chat" } else { "config" },
                "note": note,
            }),
        ))]))
    }

    #[tool(
        description = "LOCAL SETTING, on the owner's word, no confirmation, either direction. How often Orbit's OWN background polling checks the accounts: `low` every 300 s (fewer requests, to save a free connection's allowance), `medium` every 60 s (the usual pace, the default) or `high` every 20 s (fresher, more requests). It lasts across restarts and wins over `rpc_usage_mode` in config.toml; an explicit `poll_interval_s` in config.toml still wins over the mode, and the answer says so. It never touches the watchdog or any check made before an action: sending, simulating, the loss checks and the freshness of a reading before an action stay as they are. Orbit never switches this by itself; on a 429 it only suggests low."
    )]
    pub(crate) async fn set_rpc_usage_mode(
        &self,
        Parameters(args): Parameters<SetRpcUsageModeArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        #[cfg(feature = "write")]
        let before = crate::rpc_usage::effective_mode(
            &self.inner.indexer.lock().unwrap(),
            settings.mcp.rpc_usage_mode,
        );
        self.inner
            .indexer
            .lock()
            .unwrap()
            .set_flag(crate::rpc_usage::FLAG, args.mode.as_str())
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        // A setting that touches no protection; on the owner's word.
        // (The read-only build keeps no audit log.)
        #[cfg(feature = "write")]
        self.pipeline().audit.record(
            "set_rpc_usage_mode",
            "",
            "local",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &serde_json::json!({
                "by": "agent_on_owner_word",
                "surface": "mcp",
                "from": before.as_str(),
                "to": args.mode.as_str(),
            })
            .to_string(),
            None,
            None,
            None,
            None,
        );
        tracing::info!(mode = args.mode.as_str(), "RPC usage mode set from chat");
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &crate::rpc_usage::report(
                args.mode,
                true,
                settings.mcp.poll_interval_set,
                settings.mcp.poll_interval_s,
                &[],
            ),
        ))]))
    }

    #[tool(
        description = "READ. Lists known positions for a safe: each EVM position with the latest value Orbit has recorded for it (from the module's PositionManaged events Orbit has seen; a fully exited position is left out, and a position with no recorded activity is absent, not zero) plus, for a HyperEVM Safe, one entry per open Hyperliquid Core perp position (kind=perp; size is exposure, not value) and per priced Core spot balance (kind=spot). `core_positions_source` says whether the Core entries are fresh, cached from the last complete read, or unavailable."
    )]
    pub(crate) async fn list_known_positions(
        &self,
        Parameters(args): Parameters<MachineArg>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let rows = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .list_positions(&machine)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        // `last_value` is the module's value in raw accounting-currency units;
        // say so, and humanize it when the latest snapshot knows the scale.
        let ccy = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot(&machine)
            .ok()
            .flatten()
            .and_then(|s| s.nav_decimals.map(|d| (s.nav_currency, d)));
        let mut result: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                let mut v = serde_json::to_value(row).unwrap_or_default();
                v["last_value_unit"] = serde_json::json!("raw accounting-currency units");
                if let (Some((currency, decimals)), Ok(raw)) =
                    (&ccy, row.last_value.parse::<alloy::primitives::U256>())
                {
                    v["value"] = serde_json::json!(crate::portfolio::humanize_u256(raw, *decimals));
                    v["currency"] = serde_json::json!(currency);
                }
                v
            })
            .collect();
        let core_accounts = self
            .core_accounts_for(&machine, &cfg, PORTFOLIO_CALL_DEADLINE)
            .await;
        let mut answer = serde_json::json!({});
        if rows.is_empty() {
            // An empty list is what Orbit has seen, not proof of none.
            answer["evm_positions_note"] = serde_json::json!(
                "No open positions in the activity Orbit has recorded for this Safe."
            );
        }
        if !core_accounts.is_empty() {
            let (entries, source) = crate::reads::hypercore::known_positions(&core_accounts);
            result.extend(entries);
            answer["core_positions_source"] = serde_json::json!(source);
            let mut core_notes = crate::reads::hypercore::core_sleeves(
                &core_accounts,
                crate::reads::hypercore::now(),
            )
            .notes;
            // Open orders (no new read; already on `core_accounts`) and the
            // foreign-wallet caption (one best-effort read reusing the same
            // trust decision `get_hyperliquid_account_settings` makes) are
            // appended as plain notes beside the existing ones, never
            // changing a value or source above.
            core_notes.extend(crate::reads::hypercore::open_orders_line(&core_accounts));
            core_notes.extend(self.foreign_wallet_caption_for(&cfg).await);
            answer["core_notes"] = serde_json::json!(core_notes);
        }
        answer["result"] = serde_json::json!(result);
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &answer,
            &machine,
            machine_source,
        ))]))
    }

    /// The answer of a balance read while the named (or default) Safe is still `init`'s zero
    /// placeholder. `None` for a real Safe, and for "*".
    fn no_safe_to_read(&self, requested: Option<&str>) -> Option<CallToolResult> {
        let (machine, source) = self.resolve_machine(requested.map(str::to_owned)).ok()?;
        self.settings()
            .machines
            .get(&machine)
            .filter(|cfg| crate::onboard::context::is_placeholder(cfg))?;
        Some(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe": machine,
                "safe_source": source,
                "safe_address": null,
                "safe_note": crate::onboard::context::NO_SAFE_YET,
                "next": crate::setup::SETUP_NOT_FINISHED,
            }),
        ))]))
    }

    #[tool(
        description = "READ. Safe token balances across the rootfile's registered tokens, served from the latest portfolio snapshot (raw + humanized). Pass fresh=true to force an on-chain re-read. Same data path as get_portfolio."
    )]
    pub(crate) async fn get_balances(
        &self,
        Parameters(args): Parameters<GetBalancesArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Some(answer) = self.no_safe_to_read(args.machine.as_deref()) {
            return Ok(answer);
        }
        self.get_balances_within(args, PORTFOLIO_CALL_DEADLINE)
            .await
    }

    /// [`Self::get_balances`] under `limit`, the call's one deadline.
    pub(crate) async fn get_balances_within(
        &self,
        args: GetBalancesArgs,
        limit: std::time::Duration,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let freshness = if args.fresh {
            crate::portfolio::Freshness::Live
        } else {
            crate::portfolio::Freshness::ReReadIfStale
        };
        // Ensures a snapshot exists / refreshes, within the deadline.
        let doc = self
            .portfolio_read_capped(&machine, freshness, &[], Some(limit))
            .await?;
        let row = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot(&machine)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
            .ok_or_else(|| McpError::internal_error("no snapshot available", None))?;
        let balances: Vec<crate::portfolio::StoredBalance> =
            serde_json::from_str(&row.balances_json).map_err(|e| {
                McpError::internal_error(
                    crate::redact::scrub(&format!("cached balances could not be decoded: {e}")),
                    None,
                )
            })?;
        let age = (chrono::Utc::now().timestamp() - row.ts_unix).max(0);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "safe": machine,
                "safe_source": machine_source,
                "block": row.block,
                "data_age_seconds": age,
                "balances": balances,
                "accounting_currency": row.nav_currency,
                "accounting_decimals": row.nav_decimals,
                "warnings": doc.warnings,
            }),
        ))]))
    }

    #[tool(
        description = "READ. One compact portfolio document per safe: NAV in accounting currency, idle Safe balances, position values (accountForPositionBatch), guardrail state (lockdown/pause/suspend, loss-bps, root match), data age, warnings, and `exposure_groups` — per (protocol, chain) deployment gross_credit / gross_debt / net / net_floored, where debt counts NEGATIVE (so supply 10 + borrow 5 + re-supply 5 nets to 10, not 15). Read on demand: the last reading is served while it is younger than the usage cadence (`[mcp] poll_interval_s`, default 60s, or the usage mode), and read again on chain otherwise; `as_of` and `data_age_seconds` say when it was read. Pass fresh=true to force an immediate on-chain re-read. After a swap, pass tokens=[input,output] as 0x addresses (a swap quote's input.token and output.token; symbols are refused here) so both are balanceOf'd (registered_in=discovered). safe=\"*\" returns {safes:[...], global:{...}} where `global` sums NAV across safes and gives per-protocol CROSS-CHAIN exposure (each chain floored at 0 first, never netted across chains). Exposure numbers are REPORTING ONLY — no cap binds on them yet. nav.amount (single answer, each safes[] entry and global) is the portfolio value to quote: on a HyperEVM Safe it includes Hyperliquid perp account equity and the spot we can price; nav.partial and value_note say when part of it is missing or estimated; nav.evm_amount is the EVM-only figure. hyperliquid_open_orders lists each open Hyperliquid order; placed_by_orbit says whether Orbit placed it: yes, no, owner_confirmed (the owner accepted it after an alert; it may be Orbit's or the owner's) or cant_tell. get_portfolio lists in waiting_stop_losses every stop-loss given with an order that is not on Hyperliquid yet, with its state; a row that waits on the owner or on you (the package, a market, Orbit's own key) has sentence, for the person, and next, the way on; before going back to an older version this list should be empty."
    )]
    pub(crate) async fn get_portfolio(
        &self,
        Parameters(args): Parameters<GetPortfolioArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Some(answer) = self.no_safe_to_read(args.machine.as_deref()) {
            return Ok(answer);
        }
        self.get_portfolio_within(args, PORTFOLIO_CALL_DEADLINE)
            .await
    }

    /// [`Self::get_portfolio`] under `limit`, the whole call's one deadline.
    pub(crate) async fn get_portfolio_within(
        &self,
        args: GetPortfolioArgs,
        limit: std::time::Duration,
    ) -> Result<CallToolResult, McpError> {
        // What is left of the call's deadline (both builds; `CallDeadline`
        // is write-only).
        let ends = std::time::Instant::now() + limit;
        let left = || ends.saturating_duration_since(std::time::Instant::now());
        let extra = parse_portfolio_tokens(args.tokens.as_deref())?;
        // Compact JSON on purpose: this doc has a 4KB budget per machine.
        if args.machine.as_deref() == Some("*") {
            // Partial results: one machine's failure must not blank out the
            // others — failures become per-machine error entries.
            let mut docs: Vec<serde_json::Value> = Vec::new();
            let mut ok_docs: Vec<crate::portfolio::PortfolioDoc> = Vec::new();
            // Each answering Safe's headline nav, in `ok_docs` order, so
            // `global.nav.per_safe[]` can say the same figure as `safes[]`.
            let mut ok_headlines: Vec<serde_json::Value> = Vec::new();
            let mut failed: Vec<String> = Vec::new();
            let mut allocation_identity = Vec::new();
            let configured = self.settings().machines.clone();
            let mut unique: BTreeMap<(String, alloy::primitives::Address), Vec<String>> =
                BTreeMap::new();
            // A connected wallet that isn't set up has nothing Orbit can value: named beside the
            // total, never a failed read. A second name with a module still reads the Safe.
            let left_out = self.left_out_wallets();
            for (name, cfg) in &configured {
                if left_out.iter().any(|l| l.safe == *name) {
                    continue;
                }
                let chain_key = crate::chain::chain_id_for(&cfg.chain)
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| crate::kit_chain::canonicalize(&cfg.chain));
                unique
                    .entry((chain_key, cfg.safe))
                    .or_default()
                    .push(name.clone());
            }
            let core_scopes: Vec<_> = unique
                .values()
                .filter_map(|aliases| {
                    let name = &aliases[0];
                    let cfg = &configured[name];
                    (crate::chain::chain_id_for(&cfg.chain) == Some(999) && !cfg.safe.is_zero())
                        .then_some((name.clone(), cfg.safe))
                })
                .collect();
            // Each Safe's reads run under the background poll's own per-Safe
            // bound, so one slow network can't stall the others; they all run
            // at once, so that bound is the call's own.
            let budget = limit;
            let mut stalled: Vec<String> = Vec::new();
            let core_accounts =
                futures::future::join_all(core_scopes.iter().map(|(name, safe)| {
                    let cfg = &configured[name];
                    let evm = self.evm_scope_for(name, cfg);
                    let escrow = self.core_escrow_scope(name);
                    let venues = self.core_venues_for(name);
                    async move {
                        tokio::time::timeout(
                            budget,
                            crate::reads::hypercore::read_safe(name, *safe, evm, escrow, venues),
                        )
                        .await
                        .unwrap_or_else(|_| crate::reads::hypercore::timed_out(name, *safe))
                    }
                }));
            // Every Safe's read at once, each under its own bound, instead
            // of one after another.
            let freshness = if args.fresh {
                crate::portfolio::Freshness::Live
            } else if args.saved_only {
                crate::portfolio::Freshness::Saved
            } else {
                crate::portfolio::Freshness::ReReadIfStale
            };
            let reads = futures::future::join_all(unique.values().map(|aliases| {
                // A Safe with saved balances answers inside
                // the bound (less a margin), so a re-read cut off shows the
                // saved reading with its reason instead of dropping the Safe.
                // One with nothing saved has nothing to show: cut off at the
                // bound, it is named as not answering in time.
                let saved = self
                    .inner
                    .indexer
                    .lock()
                    .unwrap()
                    .latest_snapshot(&aliases[0])
                    .ok()
                    .flatten()
                    .is_some();
                let cap = saved.then(|| budget.saturating_sub(super::read_tail(budget)));
                let read = self.portfolio_read_capped(&aliases[0], freshness, &extra, cap);
                let no_safe = crate::onboard::context::is_placeholder(&configured[&aliases[0]]);
                async move {
                    // init's zero placeholder is not a Safe; there is nothing to read.
                    if no_safe {
                        return Err(McpError::invalid_params(
                            crate::onboard::context::NO_SAFE_YET,
                            None,
                        ));
                    }
                    // A fresh read is held to the per-Safe bound too; the
                    // background poll goes on catching up.
                    tokio::time::timeout(budget, read)
                        .await
                        .unwrap_or_else(|_| Err(McpError::internal_error(SAFE_READ_STALLED, None)))
                }
            }));
            // The Core reads and the Safes' reads run
            // together, so the answer waits for the slower, not their sum.
            // The gas wallets are read beside them, under the same bound.
            let gas = self.gas_wallet_rows(
                self.gas_wallets_for(unique.values().map(|aliases| &configured[&aliases[0]])),
                budget,
            );
            let (core_accounts, reads, gas_wallets) = futures::join!(core_accounts, reads, gas);
            for c in &core_accounts {
                if c.issues.contains(&crate::reads::hypercore::READ_TIMED_OUT) {
                    stalled.push(c.safe.clone());
                }
            }
            let now_ms = crate::reads::hypercore::now();
            for (aliases, read) in unique.values().zip(reads) {
                let name = aliases[0].clone();
                let cfg = configured.get(&name).cloned();
                let conflicting_aliases = aliases.iter().skip(1).any(|alias| {
                    configured[alias].module != configured[&name].module
                        || serde_json::to_value(&configured[alias].rootfile).ok()
                            != serde_json::to_value(&configured[&name].rootfile).ok()
                });
                match read {
                    Ok(mut doc) => {
                        if conflicting_aliases {
                            doc.warnings.push("Aliases for this Safe have different module or rootfile settings; aggregate coverage is uncertain.".into());
                        }
                        let mut usd_reference = false;
                        let safe = cfg.as_ref().map(|c| c.safe).unwrap_or_default();
                        if args.fresh
                            && let Some(cfg) = &cfg
                            && let Ok(provider) = self.providers().get(&cfg.chain)
                        {
                            // What is left, often nothing after a
                            // cut-off read; then the saved currency below
                            // decides. Display only (`accounting_basis`).
                            usd_reference = tokio::time::timeout(
                                left(),
                                IMakinaXModule::new(cfg.module, &provider)
                                    .accountingCurrency()
                                    .block(doc.block.into())
                                    .call(),
                            )
                            .await
                            .is_ok_and(|r| r.is_ok_and(|a| a.is_zero()));
                        }
                        if !usd_reference && let Some(cfg) = &cfg {
                            usd_reference = self
                                .inner
                                .indexer
                                .lock()
                                .unwrap()
                                .latest_snapshot(&name)
                                .ok()
                                .flatten()
                                .and_then(|row| {
                                    crate::portfolio::snapshot_currency(&row, cfg, doc.block)
                                })
                                .is_some_and(|currency| currency.is_zero());
                        }
                        allocation_identity.push((safe, usd_reference));
                        let mut encoded = serde_json::to_value(&doc).unwrap_or_default();
                        encoded["display_name"] =
                            serde_json::json!(cfg.as_ref().and_then(|c| crate::safe_labels::get(
                                &self.settings().state_dir(),
                                c
                            )));
                        // init's zero placeholder is not a Safe.
                        match cfg
                            .as_ref()
                            .map(crate::onboard::context::shown_safe_address)
                        {
                            Some(None) => {
                                encoded["safe_address"] = serde_json::Value::Null;
                                encoded["safe_note"] =
                                    serde_json::json!(crate::onboard::context::NO_SAFE_YET);
                            }
                            _ => encoded["safe_address"] = serde_json::json!(safe),
                        }
                        encoded["chain_id"] =
                            serde_json::json!(crate::chain::chain_id_for(&doc.chain));
                        encoded["aliases"] = serde_json::json!(aliases);
                        encoded["accounting_basis"] = if usd_reference {
                            serde_json::json!("oracle_reference_usd")
                        } else {
                            serde_json::Value::Null
                        };
                        // Each Safe's headline is the same one its
                        // single-Safe answer gives.
                        let own_core = core_scopes
                            .iter()
                            .position(|(n, _)| *n == name)
                            .map(|i| std::slice::from_ref(&core_accounts[i]))
                            .unwrap_or(&[]);
                        crate::portfolio::sleeves::apply_headline(
                            &mut encoded,
                            &crate::portfolio::sleeves::sleeves(
                                std::slice::from_ref(&doc),
                                own_core,
                                now_ms,
                            ),
                            crate::portfolio::sleeves::core_read(own_core),
                        );
                        ok_headlines.push(encoded["nav"]["amount"].clone());
                        docs.push(encoded);
                        ok_docs.push(doc);
                    }
                    // Not a failed read: there is no Safe yet, and the totals miss nothing.
                    Err(_)
                        if cfg
                            .as_ref()
                            .is_some_and(crate::onboard::context::is_placeholder) =>
                    {
                        docs.push(serde_json::json!({
                            "safe": name,
                            "safe_source": "wildcard",
                            "aliases": aliases,
                            "safe_address": null,
                            "safe_note": crate::onboard::context::NO_SAFE_YET,
                            "chain": cfg.as_ref().map(|c| &c.chain),
                        }));
                    }
                    Err(e) => {
                        failed.push(name.clone());
                        docs.push(serde_json::json!({
                            "safe": name,
                            "safe_source": "wildcard",
                            "aliases": aliases,
                            "safe_address": cfg.as_ref().and_then(crate::onboard::context::shown_safe_address),
                            "chain_id": cfg.as_ref().and_then(|c|crate::chain::chain_id_for(&c.chain)),
                            "chain": cfg.as_ref().map(|c|&c.chain),
                            "error": e.to_string(),
                        }));
                    }
                }
            }
            let checks = self.transfer_checks();
            let mut checked = Vec::new();
            for doc in &mut docs {
                let names = doc["aliases"].as_array().into_iter().flatten();
                let names: Vec<&str> = names.filter_map(|n| n.as_str()).collect();
                let Some(check) = names.iter().filter_map(|n| checks.get(*n)).max().copied() else {
                    continue;
                };
                let shown = doc["display_name"].as_str().or(names.first().copied());
                checked.push((shown.unwrap_or_default().to_owned(), check));
                doc["transfer_check"] = serde_json::json!(check);
            }
            // The cross-safe roll-up. Built only from the safes that
            // actually answered, and it SAYS which ones did not: a global NAV
            // that quietly omits an unreachable sibling would be a wrong
            // denominator.
            let inputs: Vec<crate::portfolio::exposure::SafeInput<'_>> = ok_docs
                .iter()
                .map(|d| crate::portfolio::exposure::SafeInput {
                    safe: &d.machine,
                    chain: &d.chain,
                    chain_id: crate::chain::chain_id_for(&d.chain),
                    nav: &d.nav.amount,
                    currency: &d.nav.currency,
                    decimals: d.nav.decimals,
                    block: d.block,
                    data_age_seconds: d.data_age_seconds,
                    groups: &d.exposure_groups,
                    in_flight: &d.bridges_in_flight,
                })
                .collect();
            // What governs the FLEET, resolved once and carried in.
            // Read-only builds have no policy engine at all, so there is
            // nothing to resolve and `None` is the honest answer: this binary
            // cannot enforce and does not claim to.
            #[cfg(feature = "write")]
            let fleet = crate::pipeline::fleet_governance(&self.pipeline());
            #[cfg(not(feature = "write"))]
            let fleet = None;
            let mut global = crate::portfolio::exposure::roll_up(&inputs, fleet);
            // Every wallet left out: a sum over nothing is no total, and never zero.
            let no_total = !left_out.is_empty() && ok_docs.is_empty() && failed.is_empty();
            if no_total {
                global.nav.amount = crate::portfolio::exposure::UNVERIFIABLE.into();
                global.nav.conservative = crate::portfolio::exposure::UNVERIFIABLE.into();
                global
                    .warnings
                    .push(crate::portfolio::left_out::NO_TOTAL.into());
            }
            if !failed.is_empty() {
                global.nav.amount = crate::portfolio::exposure::UNVERIFIABLE.into();
                global.nav.conservative = crate::portfolio::exposure::UNVERIFIABLE.into();
                global.warnings.push(format!(
                    "{} safe(s) could not be read ({}); the global NAV is a sum over an INCOMPLETE \
                     set and is therefore unverifiable. Per-safe figures below are unaffected.",
                    failed.len(),
                    failed.join(", ")
                ));
            }
            let allocation_inputs: Vec<_> = ok_docs
                .iter()
                .zip(&allocation_identity)
                .map(
                    |(doc, (safe, usd_reference))| crate::portfolio::chain_allocation::Input {
                        doc,
                        safe: *safe,
                        usd_reference: *usd_reference,
                    },
                )
                .collect();
            // One set of sleeves for chat and the owner page, inside the NAV
            // this answer reports. The EVM-only figure stays readable as
            // nav.evm_amount; the Core value folds into the HyperEVM chain
            // row.
            let sleeves = crate::portfolio::sleeves::sleeves(&ok_docs, &core_accounts, now_ms);
            let hl = crate::reads::hypercore::core_sleeves(&core_accounts, now_ms);
            let core_fold =
                (!core_accounts.is_empty()).then(|| crate::portfolio::chain_allocation::CoreFold {
                    usd: crate::portfolio::Signed::sum([hl.spot, hl.perps]),
                    partial: hl.partial,
                });
            let allocation = crate::portfolio::chain_allocation::build(
                &allocation_inputs,
                args.fresh,
                failed.is_empty() && !no_total,
                chrono::Utc::now().timestamp(),
                core_fold,
            );
            let mut global = serde_json::to_value(global).unwrap_or_default();
            global["chain_allocation"] = allocation;
            // One headline rule for the fleet and a single Safe.
            // `core_included` comes from whether the headline was actually
            // replaced, not from whether Core accounts exist.
            let headline = crate::portfolio::sleeves::apply_headline(
                &mut global,
                &sleeves,
                crate::portfolio::sleeves::core_read(&core_accounts),
            );
            global["sleeves"] = sleeves.to_json();
            per_safe_headlines(&mut global, &ok_headlines);
            // The open-orders line aggregates across every Hyperliquid Safe
            // in the fleet, the same way `summary` already aggregates perp
            // positions; no new read. The foreign-wallet caption is NOT fanned
            // out here: it would cost one extra chain-plus-HTTP read per
            // Hyperliquid Safe on every wildcard portfolio read; it stays on
            // the single-Safe `get_portfolio` and `list_known_positions`.
            let mut summary = crate::portfolio::sleeves::summary(&sleeves, &core_accounts);
            summary.extend(crate::reads::hypercore::open_orders_line(&core_accounts));
            let perp_stops = crate::reads::hypercore::perp_stops(&core_accounts);
            if !perp_stops.is_empty() {
                global["perp_stops"] = serde_json::json!(perp_stops);
            }
            let orders = self.hyperliquid_open_orders(&core_accounts);
            if !orders.is_empty() {
                global["hyperliquid_open_orders"] = serde_json::json!(orders);
            }
            let unread = crate::reads::hypercore::orders_unread(&core_accounts);
            if !unread.is_empty() {
                global["hyperliquid_open_orders_not_read"] = serde_json::json!(unread);
            }
            let closed = self.closed_perps(&core_accounts, &perp_stops);
            closed.put(&mut global);
            let waiting = self.waiting_stop_losses(&core_accounts);
            if !waiting.is_empty() {
                global["waiting_stop_losses"] = serde_json::json!(waiting);
            }
            // Name what didn't answer in time; the totals leave it out.
            // `error` carries the code in front ("-32603: ..."), so the
            // sentence is matched at its end.
            let stalled_evm = failed.iter().filter(|n| {
                docs.iter().any(|d| {
                    d["safe"] == **n
                        && d["error"]
                            .as_str()
                            .is_some_and(|e| e.ends_with(SAFE_READ_STALLED))
                })
            });
            let mut late: Vec<String> = stalled_evm.cloned().collect();
            late.extend(stalled.iter().cloned());
            late.sort();
            late.dedup();
            if !late.is_empty() {
                summary.push(stalled_line(&late));
                global["partial"] = serde_json::json!(true);
                global["stalled_safes"] = serde_json::json!(late);
            }
            if no_total {
                global["sleeves"] = serde_json::Value::Null;
                global["value_note"] = serde_json::json!(crate::portfolio::left_out::NO_TOTAL);
                summary = vec![crate::portfolio::left_out::NO_TOTAL.into()];
            }
            let gaps = left_out.iter().filter(|l| l.leaves_a_gap());
            let gaps: Vec<String> = gaps.map(|l| l.sentence()).collect();
            if !gaps.is_empty() {
                global["partial"] = serde_json::json!(true);
                summary.extend(gaps);
            }
            summary.extend(crate::bridges::transfer_check::sentences(&checked));
            global["summary"] = serde_json::json!(summary);
            if !left_out.is_empty() {
                global["left_out"] = serde_json::json!(left_out);
            }
            if !core_accounts.is_empty() {
                global["core"] = serde_json::json!({
                    "counted_usd": crate::portfolio::Signed::sum([hl.spot, hl.perps]).humanize(18),
                    "partial": hl.partial,
                    "cached": hl.cached,
                    "accounts": core_accounts.iter().map(|c| c.accounts.len()).sum::<usize>(),
                    "note": if headline.core_included {
                        "Counted inside nav.amount and sleeves: spot we can price plus perp account equity; positions are exposure, not value."
                    } else {
                        "Counted inside sleeves but NOT inside nav.amount, which could not be totalled exactly: spot we can price plus perp account equity; positions are exposure, not value."
                    },
                });
                if let Some(warnings) = global["warnings"].as_array_mut() {
                    warnings.push(serde_json::json!(
                        "Portfolio value = DeFi positions + spot balances we can price + perp account equity. Perp position sizes are exposure and are not added."
                    ));
                    for note in &hl.notes {
                        warnings.push(serde_json::json!(note));
                    }
                }
            }
            // A stopped watchdog is said where the owner reads.
            if let Some(note) = self.protection_stopped_note() {
                global["protection_note"] = serde_json::json!(note);
            }
            add_pause_fields(&mut global, self.agent_paused());
            return Ok(CallToolResult::success(vec![Content::text(
                serde_json::to_string(&serde_json::json!({
                    "safes": docs,
                    "global": global,
                    "core_accounts": core_accounts,
                    "gas_wallets": gas_wallets,
                }))
                .unwrap_or_default(),
            )]));
        }
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let freshness = if args.fresh {
            crate::portfolio::Freshness::Live
        } else {
            crate::portfolio::Freshness::ReReadIfStale
        };
        // The Safe's read and its Hyperliquid read run together, both
        // inside the call's deadline. A re-read cut off by it serves the
        // saved reading with its warning (or fails in plain words when none
        // is saved); a Core read cut off is left out and the total says so.
        let (doc, core_accounts, gas_wallets) = futures::join!(
            self.portfolio_read_capped(&machine, freshness, &extra, Some(left())),
            self.core_accounts_for(&machine, &cfg, left()),
            self.gas_wallet_rows(self.gas_wallets_for([&cfg]), left()),
        );
        let doc = doc?;
        let mut encoded = serde_json::to_value(&doc).unwrap_or_default();
        let sleeves = crate::portfolio::sleeves::sleeves(
            std::slice::from_ref(&doc),
            &core_accounts,
            crate::reads::hypercore::now(),
        );
        encoded["sleeves"] = sleeves.to_json();
        // Open orders and the foreign-wallet caption are appended to the
        // summary sentences, never mixed into the sleeves/headline figures
        // above or below: this is display text only, added after `summary`
        // returns.
        let mut summary = crate::portfolio::sleeves::summary(&sleeves, &core_accounts);
        if !core_accounts.is_empty() {
            summary.extend(crate::reads::hypercore::open_orders_line(&core_accounts));
            let perp_stops = crate::reads::hypercore::perp_stops(&core_accounts);
            if !perp_stops.is_empty() {
                encoded["perp_stops"] = serde_json::json!(perp_stops);
            }
            let orders = self.hyperliquid_open_orders(&core_accounts);
            if !orders.is_empty() {
                encoded["hyperliquid_open_orders"] = serde_json::json!(orders);
            }
            let unread = crate::reads::hypercore::orders_unread(&core_accounts);
            if !unread.is_empty() {
                encoded["hyperliquid_open_orders_not_read"] = serde_json::json!(unread);
            }
            let closed = self.closed_perps(&core_accounts, &perp_stops);
            closed.put(&mut encoded);
            let waiting = self.waiting_stop_losses(&core_accounts);
            if !waiting.is_empty() {
                encoded["waiting_stop_losses"] = serde_json::json!(waiting);
            }
            summary.extend(
                tokio::time::timeout(left(), self.foreign_wallet_caption_for(&cfg))
                    .await
                    .ok()
                    .flatten(),
            );
        }
        encoded["summary"] = serde_json::json!(summary);
        // The same headline the fleet answer gives. Display only;
        // the PortfolioDoc that policy reads keeps its EVM figure.
        crate::portfolio::sleeves::apply_headline(
            &mut encoded,
            &sleeves,
            crate::portfolio::sleeves::core_read(&core_accounts),
        );
        if !core_accounts.is_empty() {
            encoded["core_accounts"] = serde_json::json!(core_accounts);
        }
        encoded["gas_wallets"] = serde_json::json!(gas_wallets);
        if let Some(note) = self.protection_stopped_note() {
            encoded["protection_note"] = serde_json::json!(note);
        }
        add_pause_fields(&mut encoded, self.agent_paused());
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &encoded,
            &machine,
            machine_source,
        ))]))
    }

    /// The curator's own signed terms for the renewal at `due`, from the verified catalog. `None`
    /// when there is no Base payer, no verified catalog or no term.
    async fn renewal_terms_for(
        &self,
        machine: &str,
        curator: &str,
        tier: &str,
        due: i64,
    ) -> Option<crate::onboard::subscribe::QuotedTier> {
        let settings = self.settings();
        base_payer(&settings.machines, machine)?;
        let configured = settings.packages.catalog_url.as_deref()?;
        let (url, bearer) = self.effective_catalog_fetch(configured, None).ok()?;
        let index = crate::packages::catalog::fetch_verified_pricing(
            &url,
            &settings.packages.trusted_curators,
            bearer.as_deref(),
        )
        .await
        .ok()?;
        crate::onboard::paid_progress::renewal_terms(
            &index,
            curator,
            tier,
            due,
            chrono::Utc::now().timestamp(),
        )
        .ok()
    }

    /// The paying Safe's Base USDC against the curator's own price for
    /// the renewal at `due`. Every failure (no Base payer, no verified
    /// catalog, no term, no balance read) is "unchecked", never a warning.
    async fn renewal_funds_for(
        &self,
        machine: &str,
        terms: Option<&crate::onboard::subscribe::QuotedTier>,
        due: i64,
    ) -> serde_json::Value {
        use crate::onboard::paid_progress::renewal_funds;
        let now = chrono::Utc::now().timestamp();
        let unchecked = || renewal_funds(None, alloy::primitives::U256::ZERO, "", due, now);
        let settings = self.settings();
        let Some(payer) = base_payer(&settings.machines, machine) else {
            return unchecked();
        };
        let Some(terms) = terms else {
            return unchecked();
        };
        let Ok(amount) = terms.amount_raw.parse::<alloy::primitives::U256>() else {
            return unchecked();
        };
        let providers = self.providers();
        let Ok(provider) = providers.get("base") else {
            return unchecked();
        };
        let balance = crate::chain::module::IERC20::new(crate::onboard::subscribe::USDC, provider)
            .balanceOf(payer)
            .call()
            .await
            .ok();
        renewal_funds(balance, amount, &terms.amount_human, due, now)
    }

    /// The HyperEVM read scope for one Safe: its provider, module, every
    /// configured endpoint and the shared state directory.
    fn evm_scope_for(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<crate::reads::hypercore_evm::EvmScope> {
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).ok()?.clone();
        Some(crate::reads::hypercore_evm::EvmScope {
            provider,
            module: cfg.module,
            endpoints: providers
                .endpoints(&cfg.chain)
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
            state_dir: Some(self.settings().state_dir()),
            quote_ref: self
                .inner
                .packages
                .list(machine)
                .map_err(|_| "core_quote_packages_unreadable")
                .and_then(|installed| {
                    crate::packages::declared_core_quote(installed.iter().map(|p| &p.manifest), 999)
                }),
        })
    }

    /// The HIP-3 venues the Safe's installed packages declare for HyperEVM (schema 6
    /// `chains."999".hyperliquid.dexes`), each read on Core beside the default dex.
    fn core_venues_for(&self, machine: &str) -> crate::reads::hypercore::DeclaredVenues {
        crate::reads::hypercore::declared_venues(
            self.inner
                .packages
                .list(machine)
                .map_err(|_| "hyperliquid_packages_unreadable")
                .and_then(|installed| {
                    crate::packages::declared_hyperliquid(
                        installed.iter().map(|p| &p.manifest),
                        999,
                    )
                }),
        )
    }

    /// The Core read for one HyperEVM Safe (empty for every other chain),
    /// through the last-good cache so a busy Hyperliquid never reads as flat.
    /// Held to `limit`; a read cut off is [`crate::reads::hypercore::timed_out`].
    pub(super) async fn core_accounts_for(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        limit: std::time::Duration,
    ) -> Vec<crate::reads::hypercore::ManagedCore> {
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) || cfg.safe.is_zero() {
            return vec![];
        }
        vec![
            tokio::time::timeout(
                limit,
                crate::reads::hypercore::read_safe(
                    machine,
                    cfg.safe,
                    self.evm_scope_for(machine, cfg),
                    self.core_escrow_scope(machine),
                    self.core_venues_for(machine),
                ),
            )
            .await
            .unwrap_or_else(|_| crate::reads::hypercore::timed_out(machine, cfg.safe)),
        ]
    }

    /// The foreign-wallet caption, callable from both
    /// builds. `hl_account_tools` (where the real read lives --
    /// `Service::foreign_wallet_caption`) is `write`-only: an operator is
    /// a signing concept, so there is nothing to check without it. The
    /// read-only build always answers `None` here, the same as a build
    /// that simply has nothing to report.
    #[cfg(feature = "write")]
    async fn foreign_wallet_caption_for(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<String> {
        self.foreign_wallet_caption(cfg).await.map(str::to_owned)
    }
    #[cfg(not(feature = "write"))]
    async fn foreign_wallet_caption_for(
        &self,
        _cfg: &crate::settings::MachineConfig,
    ) -> Option<String> {
        None
    }

    #[tool(
        description = "READ. NAV and per-position value time series between two timestamps, from periodic snapshots, at daily or hourly resolution. Reporting-grade PnL — NOT tax-grade accounting (snapshots are periodic marks, not a transaction ledger)."
    )]
    pub(crate) async fn get_history(
        &self,
        Parameters(args): Parameters<GetHistoryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let wildcard = args.machine.as_deref() == Some("*");
        let fleet = wildcard && args.view.as_deref() == Some("events");
        let (machine, machine_source) = if wildcard {
            ("*".to_string(), "wildcard")
        } else {
            self.resolve_machine(args.machine)?
        };
        if !wildcard {
            let _ = self.machine_cfg(&machine)?;
        }
        let now = chrono::Utc::now().timestamp();
        let from = args
            .from
            .as_deref()
            .map(parse_ts_arg)
            .transpose()?
            .unwrap_or(now - 30 * 86_400);
        let to = args
            .to
            .as_deref()
            .map(parse_ts_arg)
            .transpose()?
            .unwrap_or(now);
        let page = super::paged_answer::events_cursor(args.cursor.as_deref(), &machine)?;
        if page.is_some() && args.view.as_deref() != Some("events") {
            return Err(McpError::invalid_params(
                "`cursor` goes with view=\"events\".",
                None,
            ));
        }
        // A later page keeps the first one's window.
        let (from, to) = page.as_ref().map_or((from, to), |p| (p.since, p.at));
        // Expose how far event sync has progressed: a missing
        // recent event is distinguishable from a not-yet-synced one.
        let synced_through_block = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .checkpoint(&machine)
            .unwrap_or(None);

        match args.view.as_deref().unwrap_or("values") {
            "values" => {}
            "events" => {
                // Translate the time range to a block range via the snapshot
                // ledger (falls back to the full event range when no snapshots
                // cover the window).
                let guard = self.inner.indexer.lock().unwrap();
                let names: Vec<_> = if fleet {
                    self.settings().machines.keys().cloned().collect()
                } else {
                    vec![machine.clone()]
                };
                // A later page starts where the last one ended, so more is read for it.
                let per_safe = if page.is_some() {
                    super::paged_answer::EVENTS_READ
                } else {
                    501
                };
                let event_id = |e: &crate::indexer::store::EventRow| {
                    format!("{}:{}:{}", e.machine, e.tx_hash, e.log_index)
                };
                let mut cut_off = None::<i64>;
                let mut events = Vec::new();
                let mut per_safe_checkpoints = serde_json::Map::new();
                let retention = crate::indexer::integrity::effective_retention(
                    &guard,
                    self.settings().mcp.snapshot_retention_days,
                );
                let thinned_before =
                    crate::indexer::integrity::retention_cutoff(retention.days(), now);
                for name in &names {
                    let snaps = guard.snapshots_between(name, from, to).map_err(|e| {
                        McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                    })?;
                    let (mut from_block, to_block) = match (snaps.first(), snaps.last()) {
                        (Some(a), Some(b)) => (a.block, b.block),
                        _ => (0, u64::MAX),
                    };
                    // Where readings are kept one a day, the first one
                    // in the window can be a day after its start; begin at the
                    // last reading before it instead, so no event is missed.
                    if thinned_before.is_some_and(|cut| from < cut) && !snaps.is_empty() {
                        from_block = guard
                            .snapshot_block_at_or_before(name, from)
                            .ok()
                            .flatten()
                            .map_or(0, |b| b.min(from_block));
                    }
                    let read = guard
                        .events_in_window_latest(name, from_block, to_block, from, to, per_safe)
                        .map_err(|e| {
                            McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                        })?;
                    if page.is_some() && read.len() == per_safe {
                        cut_off = cut_off.max(read.last().map(|e| e.ts_unix.unwrap_or(0)));
                    }
                    events.extend(read);
                    per_safe_checkpoints.insert(
                        name.clone(),
                        serde_json::json!(guard.checkpoint(name).ok().flatten()),
                    );
                }
                drop(guard);
                events.sort_by(|a, b| {
                    b.ts_unix
                        .cmp(&a.ts_unix)
                        .then(b.block.cmp(&a.block))
                        .then(b.tx_hash.cmp(&a.tx_hash))
                        .then(b.log_index.cmp(&a.log_index))
                        .then(a.machine.cmp(&b.machine))
                });
                let mut seen = std::collections::BTreeSet::new();
                events.retain(|event| {
                    let payload = serde_json::from_str::<serde_json::Value>(&event.payload_json)
                        .unwrap_or_default();
                    let identity = payload
                        .get("activity_chain")
                        .and_then(serde_json::Value::as_str)
                        .and_then(crate::chain::chain_id_for)
                        .map(|id| format!("chain:{id}"))
                        .filter(|_| {
                            crate::activity::transaction_url(
                                payload["activity_chain"].as_str().unwrap_or(""),
                                &event.tx_hash,
                            )
                            .is_some()
                        })
                        .unwrap_or_else(|| format!("safe:{}", event.machine));
                    seen.insert((identity, event.tx_hash.clone(), event.log_index))
                });
                if let Some(page) = &page {
                    events = super::paged_answer::after(events, &page.id, event_id)?;
                }
                // Where one Safe's events weren't all read, the others' older ones would hide the
                // gap: the list ends there for every Safe.
                if let Some(end) = cut_off {
                    events.retain(|e| e.ts_unix.unwrap_or(0) > end);
                }
                let truncated = events.len() > 500 || cut_off.is_some();
                events.truncate(500);
                let items: Vec<serde_json::Value> = events
                    .iter()
                    .map(|e| {
                        let payload = serde_json::from_str::<serde_json::Value>(&e.payload_json).unwrap_or_default();
                        serde_json::json!({
                            "safe": e.machine,
                            "log_index": e.log_index,
                            "id": event_id(e),
                            "activity": crate::activity::describe_event(&e.kind,&payload,&e.tx_hash),
                            "block": e.block,
                            "ts": e.ts_unix,
                            "kind": e.kind,
                            "initiator": e.initiator,
                            "tx_hash": e.tx_hash,
                            "payload": serde_json::from_str::<serde_json::Value>(&e.payload_json)
                                .unwrap_or(serde_json::Value::Null),
                        })
                    })
                    .collect();
                return Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string(&serde_json::json!({
                        "safe": machine,
                        "safe_source": machine_source,
                        "view": "events",
                        "truncated": truncated,
                        "next_cursor": serde_json::Value::Null,
                        "order": "newest_first_known_time_then_block",
                        "coverage": "Up to 500 locally indexed events in this window; timestamps may be unavailable. Safe owner approvals, legacy mandate changes and curator collections are not a complete history. No collection record does not prove no payment.",
                        "from_unix": from,
                        "to_unix": to,
                        "synced_through_block": synced_through_block,
                        "per_safe_checkpoints": per_safe_checkpoints,
                        "scope": if fleet { "all_configured_safes" } else { "selected_safe" },
                        "count": items.len(),
                        "events": items,
                    }))
                    .unwrap_or_default(),
                )]));
            }
            other => {
                return Err(McpError::invalid_params(
                    format!("unknown view `{}`; expected values|events", other),
                    None,
                ));
            }
        }

        let bucket_s: i64 = match args.resolution.as_deref().unwrap_or("daily") {
            "daily" => 86_400,
            "hourly" => 3_600,
            other => {
                return Err(McpError::invalid_params(
                    format!("unknown resolution `{}`; expected daily|hourly", other),
                    None,
                ));
            }
        };

        let internal =
            |e: eyre::Report| McpError::internal_error(crate::redact::scrub(&e.to_string()), None);
        // The hourly readings of the last 30 hours, for the change since yesterday.
        let recent_range = (now - 30 * 3_600, now);
        if wildcard {
            let settings = self.settings();
            let mut seen = std::collections::BTreeSet::new();
            let (mut wallets, mut recent) = (Vec::new(), Vec::new());
            for (name, cfg) in &settings.machines {
                if cfg.safe.is_zero() || !seen.insert((cfg.chain.clone(), cfg.safe)) {
                    continue;
                }
                let (_, parts) = self
                    .wallet_value_parts(name, cfg, (from, to), bucket_s, true)
                    .map_err(internal)?;
                wallets.push(parts);
                let (_, parts) = self
                    .wallet_value_parts(name, cfg, recent_range, 3_600, true)
                    .map_err(internal)?;
                recent.push(parts);
            }
            let summed = value_history::sum_wallets(&wallets, bucket_s);
            let series: Vec<serde_json::Value> =
                summed.iter().map(value_history::parts_json).collect();
            let recent = value_history::sum_wallets(&recent, 3_600);
            return Ok(CallToolResult::success(vec![Content::text(
                serde_json::to_string(&serde_json::json!({
                    "safe": "*",
                    "safe_source": machine_source,
                    "scope": "all",
                    "wallets": wallets.len(),
                    "currency": "USD",
                    "resolution": args.resolution.unwrap_or_else(|| "daily".into()),
                    "from_unix": from,
                    "to_unix": to,
                    "points": series.len(),
                    "series": series,
                    "since_yesterday": value_history::since_yesterday(&recent, now),
                    "old_count_note": value_history::old_count_note(&summed),
                }))
                .unwrap_or_default(),
            )]));
        }
        let cfg = self.machine_cfg(&machine)?;
        let (sampled, parts) = self
            .wallet_value_parts(&machine, &cfg, (from, to), bucket_s, false)
            .map_err(internal)?;
        let (_, recent) = self
            .wallet_value_parts(&machine, &cfg, recent_range, 3_600, false)
            .map_err(internal)?;
        // Say where kept history starts, and where readings are kept
        // one a day only.
        let (history_note, kept_from, one_a_day_before) = {
            let oldest = self
                .inner
                .indexer
                .lock()
                .unwrap()
                .oldest_snapshot_ts(&machine)
                .ok()
                .flatten();
            let retention = crate::indexer::integrity::effective_retention(
                &self.inner.indexer.lock().unwrap(),
                self.settings().mcp.snapshot_retention_days,
            );
            let thinned_before = crate::indexer::integrity::retention_cutoff(retention.days(), now);
            (
                history_notes(from, oldest, thinned_before),
                oldest,
                thinned_before.filter(|cut| from < *cut),
            )
        };

        let series: Vec<serde_json::Value> = sampled
            .iter()
            .zip(&parts)
            .map(|(r, p)| {
                let mut point = history_point(r);
                if let (Some(fields), serde_json::Value::Object(extra)) =
                    (point.as_object_mut(), value_history::parts_json(p))
                {
                    fields.extend(extra);
                }
                point
            })
            .collect();

        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&serde_json::json!({
                "safe": machine,
                "safe_source": machine_source,
                "currency": sampled.last().map(|r| r.nav_currency.clone()).unwrap_or_default(),
                "resolution": args.resolution.unwrap_or_else(|| "daily".into()),
                "from_unix": from,
                "to_unix": to,
                "synced_through_block": synced_through_block,
                "points": series.len(),
                "series": series,
                "since_yesterday": value_history::since_yesterday(&recent, now),
                "old_count_note": value_history::old_count_note(&parts),
                "history_starts_unix": kept_from,
                "history_starts_at": kept_from.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.to_rfc3339()),
                "one_reading_a_day_before_unix": one_a_day_before,
                "history_note": history_note,
            }))
            .unwrap_or_default(),
        )]))
    }

    /// One page of the operations ledger, with the cursor arithmetic both
    /// listers need. See [`OperationsPage`].
    ///
    /// Returns the rows, the resolved `since` (a cursor pins it, so page two
    /// cannot drift onto a different window), and the cursor for the next page.
    /// `scope_tag` keeps the two tools' cursors from being interchangeable:
    /// a cursor is only valid for the filters it was issued under.
    fn operations_page(
        &self,
        scope_tag: &str,
        q: crate::indexer::store::OperationQuery<'_>,
        since_arg: Option<&str>,
        cursor_arg: Option<&str>,
        limit_arg: Option<u32>,
    ) -> Result<OperationsPage, McpError> {
        let scope = serde_json::json!([scope_tag, q.machine, q.status]).to_string();
        let cursor = crate::activity::Cursor::parse(cursor_arg, &scope)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let since = since_arg
            .map(parse_ts_arg)
            .transpose()?
            .unwrap_or_else(|| chrono::Utc::now().timestamp() - 14 * 86_400);
        let since = cursor.as_ref().map(|c| c.since).unwrap_or(since);
        let limit = limit_arg.unwrap_or(50).clamp(1, 500);
        let mut rows = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .operations_page(crate::indexer::store::OperationQuery {
                since,
                before: cursor.as_ref().map(|c| (c.at, c.id.as_str())),
                limit: limit + 1,
                ..q
            })
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let has_more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let next_cursor = has_more
            .then(|| {
                rows.last()
                    .map(|o| crate::activity::Cursor::encode(since, o.updated_unix, &o.id, &scope))
            })
            .flatten();
        Ok(OperationsPage {
            rows,
            since,
            limit,
            next_cursor,
        })
    }

    #[tool(
        description = "READ. The operations ledger, INCLUDING closed rows — the counterpart to list_incomplete_operations, which deliberately excludes them. This is how you read back a human attestation: `executed_attested` / `not_executed_attested` rows carry `attestation` in their detail (finding, evidence, attested_by, at_unix, plus the superseded machine status and reason), and they are deliberately NOT plain `executed`, because a human's word is weaker evidence than an observed receipt and a later reader must be able to tell which is which. Filter with `status`; bounded by `since` (default 14 days) and `limit` (default 50, max 500). Each row carries the same `disposition` as the incomplete list."
    )]
    pub(crate) async fn list_operations(
        &self,
        Parameters(args): Parameters<ListOperationsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let page = self.operations_page(
            "operations",
            crate::indexer::store::OperationQuery {
                machine: args.machine.as_deref(),
                status: args.status.as_deref(),
                ..Default::default()
            },
            args.since.as_deref(),
            args.cursor.as_deref(),
            args.limit,
        )?;
        let OperationsPage {
            rows: ops,
            since,
            limit,
            next_cursor,
        } = page;
        let settings = self.settings();
        let rows: Vec<serde_json::Value> = ops
            .iter()
            .map(|o| {
                let mut v = serde_json::to_value(o).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(obj) = v.as_object_mut() {
                    if let Some(cfg) = settings.machines.get(&o.machine) {
                        obj.insert(
                            "bridge_refresh".into(),
                            serde_json::json!(super::bridge_refresh::review(o, cfg)),
                        );
                    }
                    let detail = serde_json::from_str(&o.detail_json).ok();
                    #[cfg_attr(not(feature = "write"), allow(unused_mut))]
                    let mut activity =
                        crate::activity::describe(None, detail.as_ref(), o.tx_hash.as_deref());
                    // The owners' subscription approval is a Payments
                    // row naming the amount and the plan, read from the
                    // review the operation id points at (write builds only:
                    // the read-only build has no subscription checkout).
                    #[cfg(feature = "write")]
                    if let Some(hex) =
                        o.id.strip_prefix(super::subscription_checkout_tools::PREFIX)
                        && let Ok(id) = hex.parse::<alloy::primitives::B256>()
                        && let Ok(review) =
                            super::subscription_checkout_tools::load(&settings.state_dir(), id)
                    {
                        let terms = &review.plan.confirmed_quote.terms;
                        let tier = {
                            let mut c = review.plan.tier.chars();
                            c.next()
                                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                                .unwrap_or_default()
                        };
                        activity["category"] = serde_json::json!("subscription_payments");
                        activity["kind"] = serde_json::json!("subscription_approval");
                        activity["label"] = serde_json::json!(format!(
                            "Subscription approval · {} {} to the {tier} plan",
                            terms.amount_human, terms.token_symbol
                        ));
                    }
                    obj.insert("activity".into(), activity);
                    if let Some(told) =
                        crate::reliability::instead_of::told_json(&o.detail_json, &o.status, None)
                    {
                        obj.insert("earlier_transfer".into(), told);
                    }
                    if crate::reliability::instead_of::is_superseded(&o.detail_json) {
                        obj.insert("first_version_only".into(), serde_json::json!(true));
                    }
                    obj.insert(
                        "disposition".into(),
                        serde_json::json!(crate::reliability::disposition_for(
                            &o.status,
                            o.reason_code.as_deref(),
                            o.remediation.as_deref()
                        )),
                    );
                }
                if o.kind == "bridge" {
                    super::bridge_refresh::redact_output(&mut v);
                }
                v
            })
            .collect();
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&serde_json::json!({
                "next_cursor": next_cursor,
                "coverage": "Locally recorded operations in this time window. Rows can change as pending operations resolve; deduplicate by id.",
                "safe_filter": args.machine,
                "since_unix": since,
                "status_filter": args.status,
                "limit": limit,
                "count": rows.len(),
                "truncated": next_cursor.is_some(),
                "operations": rows,
            }))
            .unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "READ. The EXECUTION ledger, newest first: every broadcast execution with the sim receipt id it was authorized on, the mandate verdict that authorized it (`mandate_verdict` = the policy evaluation recorded at execution time; null on legacy rows, and said so), the tx hash / status / gas / block, and — when the action went through a review — how that review resolved (`review`: pending id, status, mode, reason). This is the per-action counterpart to `list_operations` (which is the attempt-and-failure ledger, including attempts that never broadcast) and `get_confirmation` (one review by id). Fleet-wide unless `safe` is given; bounded by `since` (default 14 days) and `limit` (default 50, max 500)."
    )]
    pub(crate) async fn list_executions(
        &self,
        Parameters(args): Parameters<ListExecutionsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let scope = serde_json::json!(["executions", args.machine]).to_string();
        let cursor = crate::activity::Cursor::parse(args.cursor.as_deref(), &scope)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let since = args
            .since
            .as_deref()
            .map(parse_ts_arg)
            .transpose()?
            .unwrap_or_else(|| chrono::Utc::now().timestamp() - 14 * 86_400);
        let since = cursor.as_ref().map(|c| c.since).unwrap_or(since);
        let limit = args.limit.unwrap_or(50).clamp(1, 500);
        let settings = self.settings();
        let libraries = self.libraries();
        #[cfg(feature = "write")]
        type SendGroup = crate::pipeline::core_transfer::SendGroup;
        // Nothing is pending in the read-only build.
        #[cfg(not(feature = "write"))]
        type SendGroup = ();
        // The ledger lock lives in this block only: the Core reads below await.
        #[cfg_attr(not(feature = "write"), allow(unused_mut))]
        let (has_more, next_cursor, mut out, pending_core, pending_orders) = {
            #[cfg_attr(not(feature = "write"), allow(unused_mut))]
            let mut pending_core: Vec<(
                usize,
                serde_json::Value,
                String,
                i64,
                SendGroup,
            )> = Vec::new();
            // Same shape for ORDERS: an enqueued order is not a filled one.
            let mut pending_orders: Vec<(usize, serde_json::Value, String, i64, bool)> = Vec::new();
            let guard = self.inner.indexer.lock().unwrap();
            let mut rows = guard
                .executions_page(
                    args.machine.as_deref(),
                    since,
                    cursor.as_ref().map(|c| (c.at, c.id.as_str())),
                    limit + 1,
                )
                .map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
            let has_more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let next_cursor = has_more
                .then(|| {
                    rows.last().map(|e| {
                        crate::activity::Cursor::encode(
                            since,
                            e.ts_unix,
                            &e.idempotency_key,
                            &scope,
                        )
                    })
                })
                .flatten();
            let mut out = Vec::with_capacity(rows.len());
            for ex in &rows {
                // A confirmed execution reuses the pending id as its idempotency
                // key (`pipeline::run_confirmed`), which is how `get_confirmation`
                // joins them; the same join, in the other direction.
                let review = guard
                    .get_pending(&ex.idempotency_key)
                    .map_err(|e| {
                        McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                    })?
                    .map(|p| {
                        serde_json::json!({
                            "pending_id": p.id,
                            "status": p.status,
                            "mode": p.mode,
                            "reason": p.reason,
                            "target": p.target,
                        })
                    });
                let mandate_verdict = match &ex.policy_json {
                    Some(raw) => serde_json::from_str::<serde_json::Value>(raw)
                        .unwrap_or_else(|_| serde_json::json!({ "raw": raw })),
                    None => serde_json::Value::Null,
                };
                let result = serde_json::from_str::<serde_json::Value>(&ex.result_json).ok();
                let own_row = guard
                    .get_operation(&ex.idempotency_key)
                    .map_err(|e| {
                        McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                    })?
                    .filter(|o| o.machine == ex.machine);
                let earlier_transfer = crate::reliability::instead_of::told_json(
                    own_row.as_ref().map_or("", |o| o.detail_json.as_str()),
                    &ex.status,
                    result.as_ref(),
                );
                let operation = own_row
                    .filter(|o| o.tx_hash == ex.tx_hash)
                    .and_then(|o| serde_json::from_str::<serde_json::Value>(&o.detail_json).ok());
                let mut activity = crate::activity::describe(
                    result.as_ref(),
                    operation.as_ref(),
                    ex.tx_hash.as_deref(),
                );
                if let Some(cfg) = settings.machines.get(&ex.machine)
                    && let Some(detail) = crate::activity::core_escrow_detail(
                        &cfg.chain,
                        libraries.get(&ex.machine),
                        operation.as_ref(),
                    )
                {
                    activity["detail"] = serde_json::json!(detail);
                }
                if let Some(order) = result
                    .as_ref()
                    .and_then(|r| r.get("core_order"))
                    .filter(|c| c["execution"] == "enqueued")
                {
                    if let Some(detail) = order["activity_detail"].as_str() {
                        activity["detail"] = serde_json::json!(detail);
                    }
                    #[cfg(feature = "write")]
                    if pending_orders.len() < 3 {
                        use crate::pipeline::core_perp::{EQUAL_ORDER_REACH_S, has_equal_order};
                        // Records that can't be read count as an equal order: no result is shown.
                        let equal = guard
                            .executions_page(
                                Some(&ex.machine),
                                ex.ts_unix.saturating_sub(EQUAL_ORDER_REACH_S),
                                Some((ex.ts_unix.saturating_add(EQUAL_ORDER_REACH_S + 1), "")),
                                u32::MAX,
                            )
                            .map_or(true, |near| {
                                has_equal_order(&near, &ex.idempotency_key, order, ex.ts_unix)
                            });
                        pending_orders.push((
                            out.len(),
                            order.clone(),
                            ex.machine.clone(),
                            ex.ts_unix,
                            equal,
                        ));
                    }
                }
                // A sent withdraw's recorded Core state; the live
                // read for the newest pending ones happens after the ledger lock.
                if let Some(transfer) = result.as_ref().and_then(|r| r.get("core_transfer")) {
                    if let Some(detail) = transfer["activity_detail"]
                        .as_str()
                        .or_else(|| transfer["status_line"].as_str())
                    {
                        activity["detail"] = serde_json::json!(detail);
                    }
                    #[cfg(feature = "write")]
                    if transfer["execution"] == "evm_confirmed_core_pending"
                        && pending_core.len() < 3
                    {
                        pending_core.push((
                            out.len(),
                            transfer.clone(),
                            ex.machine.clone(),
                            ex.ts_unix,
                            crate::pipeline::core_transfer::send_group_in(
                                &guard,
                                &ex.machine,
                                &ex.idempotency_key,
                                transfer,
                                ex.ts_unix,
                            ),
                        ));
                    }
                }
                // An internal request identity, not for agents.
                let mut stored_result = serde_json::from_str::<serde_json::Value>(&ex.result_json)
                    .unwrap_or(serde_json::Value::Null);
                if let Some(o) = stored_result.as_object_mut() {
                    o.remove("request_digest");
                }
                out.push(serde_json::json!({
                "activity": activity,
                "earlier_transfer": earlier_transfer,
                "idempotency_key": ex.idempotency_key,
                "safe": ex.machine,
                "initiator": ex.initiator,
                "sim_receipt_id": ex.sim_receipt_id,
                "tx_hash": ex.tx_hash,
                "status": ex.status,
                "gas_used": ex.gas_used,
                "block": ex.block,
                "ts_unix": ex.ts_unix,
                "mandate_verdict": mandate_verdict,
                "mandate_verdict_note": if ex.policy_json.is_none() {
                    serde_json::json!("legacy row: no policy verdict was recorded at execution time")
                } else {
                    serde_json::Value::Null
                },
                "review": review,
                "result": stored_result,
            }));
            }
            (has_more, next_cursor, out, pending_core, pending_orders)
        };
        #[cfg(feature = "write")]
        for (index, transfer, machine, sent_unix, group) in pending_core {
            let safe = settings.machines.get(&machine).map(|cfg| cfg.safe);
            let now_unix = chrono::Utc::now().timestamp();
            // A move between the Safe's own perp dexes is judged on its Hyperliquid ledger, not on
            // spot.
            let current = if transfer["kind"] == "dex_move" {
                let now = match safe {
                    Some(safe) => {
                        crate::pipeline::core_transfer::read_dex_move_ledger(safe, &transfer, group)
                            .await
                    }
                    None => None,
                };
                crate::pipeline::core_transfer::dex_move_outcome(
                    &transfer,
                    now.as_ref(),
                    sent_unix,
                    now_unix,
                )
            } else if transfer["kind"] == "spot_buy" {
                // Judged by its own order below; a record without one can't be.
                if out[index]["result"]["core_order"]["order"].is_object() {
                    continue;
                }
                crate::pipeline::core_transfer::spot_buy_result(&serde_json::Value::Null)
            } else {
                let now = match safe {
                    Some(safe) => crate::pipeline::core_transfer::read_ledger(safe, group).await,
                    None => None,
                };
                crate::pipeline::core_transfer::ledger_outcome(
                    &transfer,
                    now.as_ref(),
                    safe.unwrap_or_default(),
                    sent_unix,
                    now_unix,
                )
            };
            if let Some(detail) = current["activity_detail"].as_str() {
                out[index]["activity"]["detail"] = serde_json::json!(detail);
            }
            out[index]["result"]["core_transfer"]["current"] = current;
        }
        // Share recent fills per Safe, but resolve each recorded cloid through
        // orderStatus: REST fills expose oid, not necessarily cloid.
        #[cfg(feature = "write")]
        if !pending_orders.is_empty() {
            // Extra per-order venue reads must not turn a page with many
            // orders into minutes of serial timeouts. Unfinished reads stay
            // explicitly unknown and can be checked on the next refresh.
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut fills_by_machine: std::collections::BTreeMap<
                String,
                Option<serde_json::Value>,
            > = Default::default();
            for (index, order, machine, recorded_unix, equal) in pending_orders {
                let fills = match fills_by_machine.get(&machine) {
                    Some(f) => f.clone(),
                    None => {
                        let f = match settings.machines.get(&machine) {
                            Some(cfg) => tokio::time::timeout_at(
                                deadline,
                                crate::pipeline::core_perp::user_fills_default(cfg.safe),
                            )
                            .await
                            .ok()
                            .flatten(),
                            None => None,
                        };
                        fills_by_machine.insert(machine.clone(), f.clone());
                        f
                    }
                };
                let status = match (
                    settings.machines.get(&machine),
                    order["order"]["cloid"].as_str(),
                ) {
                    (Some(cfg), Some(cloid)) if tokio::time::Instant::now() < deadline => {
                        tokio::time::timeout_at(
                            deadline,
                            crate::pipeline::core_perp::order_status_default(cfg.safe, cloid),
                        )
                        .await
                        .ok()
                        .flatten()
                    }
                    _ => None,
                };
                let current = if equal {
                    serde_json::json!({
                        "state": "unresolvable",
                        "status_line": crate::pipeline::core_perp::EQUAL_ORDERS_LINE,
                    })
                } else {
                    crate::pipeline::core_perp::order_outcome(
                        &order,
                        status.as_ref(),
                        fills.as_ref(),
                        recorded_unix,
                    )
                };
                if let Some(detail) = current["activity_detail"].as_str() {
                    out[index]["activity"]["detail"] = serde_json::json!(detail);
                }
                if let Some(transfer) = out[index]["result"]
                    .get_mut("core_transfer")
                    .filter(|t| t["kind"] == "spot_buy")
                {
                    let bought = crate::pipeline::core_transfer::spot_buy_result(&current);
                    let detail = bought["activity_detail"].clone();
                    transfer["current"] = bought;
                    out[index]["activity"]["detail"] = detail;
                }
                out[index]["result"]["core_order"]["current"] = current;
            }
        }
        #[cfg(not(feature = "write"))]
        let _ = (pending_core, pending_orders);
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&serde_json::json!({
                "next_cursor": next_cursor,
                "coverage": "Locally broadcast executions in this time window. Legacy action/chain metadata may be unavailable. Curator collections and external Safe activity are not complete here.",
                "since_unix": since,
                "safe_filter": args.machine,
                "limit": limit,
                "count": out.len(),
                "truncated": has_more,
                "executions": out,
                "note": "only BROADCAST executions appear here — attempts that failed before any tx was sent are in list_operations; sim receipts themselves are in-memory and expire, so `sim_receipt_id` is the reference recorded at execution time",
            }))
            .unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "READ. The curator's BILLING picture for a safe — `GET /v1/billing_status` on every curator whose feed-bearing package is installed for the safe, read with the safe's `dlk_` key and passed through AS THE CURATOR REPORTS IT, except that an answer with an older payment index than one Orbit already saw is replaced by that newer one, while its own dates hold, and `older_answer_ignored` says so (`billing`: mode, effective tier with paid vs granted rank, every layer with its state — current/due/lapsed — payment dates and terms, index freshness). Orbit adds source and key-binding provenance plus `package_access`: a validated access rank for this Safe, or unknown. It accepts consistent current issuer grants and entitled paid layers, including retained access, without claiming that a new payment settled. Exact Safe-bound credentials and legacy unscoped credentials are distinguished in `key_scope`. `safe_binding` compares the curator's own `safe` field with this safe's address and states a mismatch verbatim. No key registered → an entry saying so and how to register. No feed-bearing package → a note. The key value never appears. Never requests collection. A recorded pending payment triggers one bounded index reconciliation with no tier, preserving the existing payment across restart. Set refresh_index=false for passive dashboard reads: GET only, no index reconciliation or persisted payment-progress changes (Orbit still records the newest answer it saw). `plan` gives the plan state and `next_payment_due` (the paid period's end); `renewal` gives `next_payment_due`, `due` and `auto_renew` (the owner's signed renewal consent, `{tier, max_price_per_period}`, or null; `get_plans` reads its `auto_renew` from it); `feed_access` reports paid feeds a confirmed plan reopened or that the curator still refuses. Relay `status_line` to the person: one plain line for the plan, plus a warning when the Safe on Base that pays holds less USDC than the curator's price for the next renewal; every other field agrees with it."
    )]
    pub(crate) async fn get_billing_status(
        &self,
        Parameters(args): Parameters<BillingStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.billing_status(args, true).await
    }

    /// The billing read behind `get_billing_status`. `check_funds`
    /// compares the paying Safe's Base USDC with the curator's price for the
    /// next renewal, which costs a catalog fetch and one balance read; the
    /// person-facing reads ask for it, the internal ones (checkout preparation,
    /// renewal) do not need it.
    pub(crate) async fn billing_status(
        &self,
        args: BillingStatusArgs,
        check_funds: bool,
    ) -> Result<CallToolResult, McpError> {
        let refresh_index = args.refresh_index.unwrap_or(true);
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let installed =
            self.inner.packages.list(&machine).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        // One read per CURATOR: billing is subscriber-scoped, not
        // package-scoped (the curator's endpoint takes no package param and
        // the key IS the subscriber). The first feed-bearing package per
        // curator, in package-id order, supplies the endpoint and — when its
        // record carries one — the key.
        let mut per_curator: BTreeMap<
            String,
            (&crate::packages::registry::InstalledPackage, String),
        > = BTreeMap::new();
        let mut sorted: Vec<&crate::packages::registry::InstalledPackage> =
            installed.iter().collect();
        sorted.sort_by(|a, b| a.package_id.cmp(&b.package_id));
        for p in &sorted {
            let Some(feed) = crate::chain::chain_id_for(&cfg.chain)
                .and_then(|id| p.manifest.chain_section(id))
                .and_then(|c| c.feed.as_ref())
            else {
                continue;
            };
            per_curator
                .entry(p.manifest.curator.id.clone())
                .or_insert_with(|| {
                    (
                        *p,
                        crate::packages::catalog::feed_origin(feed.endpoint.trim()),
                    )
                });
        }
        if per_curator.is_empty()
            && let Some(p) = sorted.first().copied()
        {
            let endpoint =
                billing_endpoint_for(&self.inner.credentials, &p.manifest.curator.id, cfg.safe);
            per_curator.insert(p.manifest.curator.id.clone(), (p, endpoint));
        }
        let plan_needs = self
            .plan_needs(&machine, &cfg, &installed, check_funds)
            .await;
        let http = crate::feed::curator_http_client();
        let safe_addr = format!("{:?}", cfg.safe);
        let mut in_progress = false;
        let mut curators = Vec::with_capacity(per_curator.len());
        for (curator, (pkg, endpoint)) in &per_curator {
            // Store first, leftover package-record key only when the store
            // has nothing for this curator+safe. A leftover 0.6.x record
            // must not shadow a safe-bound credential. `key_scope` is a
            // MEASUREMENT: a key bound to this safe says so, and one that
            // predates the binding says it does not know.
            let leftover_record = pkg
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty());
            // The origin a key without a recorded acceptance may go to: the
            // feed the package's signed manifest declares on this chain.
            let declared = declared_feed_endpoint(pkg, &cfg.chain);
            let (key, key_source, key_scope): (
                Option<crate::credentials::ResolvedKey>,
                &str,
                String,
            ) = match self.inner.credentials.key_for_safe(curator, cfg.safe) {
                Some(r) => {
                    let scope = match r.scope {
                        crate::credentials::KeyScope::Exact => {
                            "issued by the curator AGAINST THIS SAFE — the picture below is \
                                 this safe's"
                                .to_string()
                        }
                        crate::credentials::KeyScope::LegacyUnscoped => {
                            "registered for this CURATOR before credentials were bound to a \
                                 safe, so it is not verified as THIS safe's — the same key \
                                 answers for every safe that names this curator. Registering \
                                 from the owner console binds one to this safe."
                                .to_string()
                        }
                    };
                    (Some(r), "curator_store", scope)
                }
                None => match leftover_record {
                    Some(k) => (
                        Some(crate::credentials::ResolvedKey {
                            api_key: k.to_string(),
                            scope: crate::credentials::KeyScope::LegacyUnscoped,
                            validated_against: None,
                        }),
                        "package_record",
                        "registered on this safe's package record, which predates safe-bound \
                         credentials — filed under this safe, never confirmed as its own by the \
                         curator"
                            .to_string(),
                    ),
                    None => (None, "curator_store", String::new()),
                },
            };
            let mut entry = serde_json::json!({
                "curator": curator,
                "package_id": pkg.package_id,
                "endpoint": endpoint,
                "key_source": if key.is_some() { serde_json::json!(key_source) } else { serde_json::Value::Null },
                "key_scope": if key.is_some() { serde_json::json!(key_scope) } else { serde_json::Value::Null },
            });
            let Some(key) = key else {
                entry["read"] = serde_json::json!("no_key");
                entry["note"] = serde_json::json!(format!(
                    "no curator key for this safe: nothing was asked. Register one with `{}` — \
                     the USER types it into their own terminal",
                    crate::key_scope::register_command(curator, Some(&safe_addr))
                ));
                curators.push(entry);
                continue;
            };
            // The key goes only to the origin it was issued for, never
            // in cleartext ([`crate::key_scope`]). Otherwise nothing is sent.
            let Some(key) = key.scoped(declared.as_deref()).filter(|k| {
                crate::key_scope::bearer_for(&crate::feed::billing::billing_status_url(endpoint), k)
                    .is_some()
            }) else {
                entry["read"] = serde_json::json!("key_not_for_this_endpoint");
                entry["note"] = serde_json::json!(crate::key_scope::key_not_for_this_endpoint(
                    curator,
                    Some(&safe_addr)
                ));
                curators.push(entry);
                continue;
            };
            // Reads can reconcile and persist progress too. Serialize with
            // collection so a stale observation cannot overwrite its pre-send
            // record or race the atomic progress-file replacement.
            //
            // A read that meets a collection or reconciliation in
            // progress does not fail. It answers the last known picture as a
            // passive read (no reconciliation, nothing persisted) and says so
            // with a typed `in_progress`.
            let _progress_guard = if refresh_index {
                crate::watchdog_runtime::StartupLock::acquire(
                    &self.settings().state_dir().join("subscription-collection"),
                )
                .ok()
            } else {
                None
            };
            let reconcile = refresh_index && _progress_guard.is_some();
            if refresh_index && !reconcile {
                in_progress = true;
                entry["in_progress"] = serde_json::json!(true);
            }
            // Reconciliation remains available after consent expiry/requote. It never
            // relies on an unrelated global tier receipt to discover prior payment.
            let mut payment = None;
            for tier in ["basic", "pro"] {
                if let Some(prior) = crate::onboard::paid_progress::load(
                    &self.settings().state_dir(),
                    cfg.safe,
                    curator,
                    endpoint,
                    tier,
                )
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
                {
                    let priority = |p: &crate::onboard::paid_progress::Progress| {
                        (
                            matches!(
                                p.state.as_str(),
                                "sending" | "pending" | "awaiting_index" | "unknown"
                            ),
                            p.started_unix,
                        )
                    };
                    if payment
                        .as_ref()
                        .is_none_or(|p| priority(p) < priority(&prior))
                    {
                        payment = Some(prior);
                    }
                }
            }
            let billing_read = if reconcile
                && payment.as_ref().is_some_and(|p| {
                    matches!(
                        p.state.as_str(),
                        "sending" | "pending" | "awaiting_index" | "unknown"
                    )
                }) {
                entry["index_reconciliation"] = serde_json::json!(
                    "Requested index refresh without collection (empty body; no tier)"
                );
                crate::feed::billing::reconcile(
                    &crate::feed::check_now_http_client(),
                    endpoint,
                    &key,
                )
                .await
            } else {
                crate::feed::billing::fetch(&http, endpoint, &key).await
            };
            match billing_read {
                crate::feed::billing::BillingRead::Reported(body) => {
                    // An answer older than the newest one already seen
                    // never replaces it (kept per Safe and curator, on disk).
                    let (body, older) = crate::onboard::billing_record::newest(
                        &self.settings().state_dir(),
                        cfg.safe,
                        curator,
                        endpoint,
                        body,
                        chrono::Utc::now().timestamp(),
                    );
                    if let Some(older) = older {
                        entry["older_answer_ignored"] = older;
                    }
                    // The curator's own binding vs this safe: a fact, stated.
                    let bound = body
                        .get("safe")
                        .and_then(|s| s.as_str())
                        .map(str::to_string);
                    entry["safe_binding"] = match &bound {
                        Some(b) if b.eq_ignore_ascii_case(&safe_addr) => serde_json::json!({
                            "matches": true,
                            "curator_says": b,
                        }),
                        Some(b) => serde_json::json!({
                            "matches": false,
                            "curator_says": b,
                            "note": format!(
                                "the key on file is bound to {b}, not {safe_addr} — this picture \
                                 belongs to that safe, not this one"
                            ),
                        }),
                        None => serde_json::json!({
                            "matches": serde_json::Value::Null,
                            "note": "the curator did not state which safe this key is bound to \
                                     (`safe` absent or null — a comp-only key has none)",
                        }),
                    };
                    let mut activating_now = false;
                    if let Some(p) = &mut payment {
                        let before = p.state.clone();
                        crate::onboard::paid_progress::observe(p, &body);
                        if reconcile {
                            crate::onboard::paid_progress::save(&self.settings().state_dir(), p)
                                .map_err(|e| {
                                    McpError::internal_error(crate::redact::scrub(&e), None)
                                })?;
                            self.note_payment_transition(&machine, &before, &p.state, curator);
                            #[cfg(feature = "write")]
                            self.note_collected_payment(&machine, p);
                        }
                        entry["payment_progress"] =
                            crate::onboard::paid_progress::next_with_collect(p, &body);
                        // A collected payment the issuer has not indexed
                        // yet is "activating", not "lapsed". Judged on the paid
                        // tier itself: free access (rank 0) still verifies
                        // while the paid period is not yet indexed.
                        if let Ok(payer) = self.subscription_payer(&machine)
                            && let Some(activating) =
                                crate::onboard::subscription_consent::activating_payment(
                                    &self.settings().state_dir(),
                                    &payer,
                                    chrono::Utc::now().timestamp(),
                                )
                            // Only this curator's payment.
                            && activating.curator == *curator
                            && activating.endpoint == *endpoint
                            && !crate::onboard::paid_progress::payment_current(
                                &body,
                                cfg.safe,
                                &activating.tier,
                            )
                        {
                            activating_now = true;
                            entry["access_activating"] = serde_json::json!(true);
                            entry["access_note"] =
                                serde_json::json!(crate::onboard::paid_progress::ACTIVATING);
                        }
                    }
                    entry["read"] = serde_json::json!("reported");
                    entry["package_access"] =
                        match crate::feed::billing::verified_access_rank(&body, cfg.safe) {
                            Some(rank) => serde_json::json!({"status":"verified", "rank":rank}),
                            None => serde_json::json!({"status":"unknown"}),
                        };
                    // Due time and what the signed consent allows.
                    #[cfg(feature = "write")]
                    let consent = self
                        .pipeline()
                        .mandates
                        .active_global()
                        .filter(|g| crate::policy::g1_runtime::names_safe(g, &machine))
                        .and_then(|g| g.global.auto_renew);
                    #[cfg(feature = "write")]
                    let consent = consent
                        .as_ref()
                        .map(|a| (a.tier.as_str(), a.max_price_per_period.as_str()));
                    #[cfg(not(feature = "write"))]
                    let consent: Option<(&str, &str)> = None;
                    // ONE decision at one clock; the line,
                    // the renewal block and the funds check all read it.
                    let decision = crate::onboard::paid_progress::decide(
                        &body,
                        cfg.safe,
                        activating_now,
                        consent,
                        chrono::Utc::now().timestamp(),
                    );
                    let mut renewal = decision.renewal_block();
                    // The plan's state and its two dates, by name.
                    entry["plan"] = crate::onboard::billing_record::plan_block(&decision);
                    // A confirmed plan reopens the paid feeds it covers.
                    if reconcile
                        && let Some(confirmed) =
                            super::billing_feed_access::Confirmed::of(&decision.plan)
                        && let Some(rank) =
                            crate::feed::billing::verified_access_rank(&body, cfg.safe)
                    {
                        let feeds = self
                            .reopen_paid_feeds(&machine, curator, rank, confirmed)
                            .await;
                        if !feeds.is_null() {
                            entry["feed_access"] = feeds;
                        }
                    }
                    // Whether the first automatic renewal still needs the owner
                    // (no payment on record, or a record Orbit cannot read). The
                    // record is the same one renew_subscription reads.
                    let ledger = renewal["tier"].as_str().and_then(|tier| {
                        crate::onboard::paid_progress::load_sends(
                            &self.settings().state_dir(),
                            cfg.safe,
                            curator,
                            endpoint,
                            tier,
                        )
                        .ok()
                        .flatten()
                    });
                    let needs_owner = !renewal["tier"].is_null() && ledger.is_none();
                    let mut line = decision.status_line_with(needs_owner);
                    let mut funds = None;
                    // The plan's terms now against the last payment's, by the rule
                    // renew_subscription applies.
                    #[cfg(feature = "write")]
                    let mut terms_note = None;
                    if check_funds && let Some((tier, due)) = decision.renewal_ahead() {
                        let terms = self.renewal_terms_for(&machine, curator, &tier, due).await;
                        #[cfg(feature = "write")]
                        {
                            terms_note = terms
                                .as_ref()
                                .zip(ledger.as_ref())
                                .and_then(|(t, l)| crate::onboard::paid_progress::terms_note(t, l));
                            if let Some(changed) = terms_note
                                .as_ref()
                                .and_then(|n| decision.status_line_terms(n))
                            {
                                line = changed;
                            }
                        }
                        let read = self.renewal_funds_for(&machine, terms.as_ref(), due).await;
                        line = crate::onboard::paid_progress::with_funds(line, &read);
                        entry["renewal_funds"] = read.clone();
                        funds = Some(read);
                    }
                    // `renewal.next` agrees with the line above and
                    // never names a call that would only answer needs_owner.
                    if let Some(next) = renewal["next"].as_str().map(str::to_owned) {
                        let next = crate::onboard::paid_progress::renewal_next(
                            next,
                            &decision,
                            needs_owner,
                            funds.as_ref(),
                        );
                        #[cfg(feature = "write")]
                        let next = match &terms_note {
                            Some(n) => crate::onboard::paid_progress::renewal_next_terms(
                                next,
                                &decision,
                                n,
                                funds.as_ref(),
                            ),
                            None => next,
                        };
                        renewal["next"] = serde_json::json!(next);
                    }
                    #[cfg(feature = "write")]
                    if let Some(n) = &terms_note
                        && decision.status_line_terms(n).is_some()
                    {
                        renewal["terms_change"] = n.block();
                    }
                    // Never "nothing to pay" while an installed or
                    // selected package needs a higher plan than this Safe has.
                    if let Some(granted) = decision.nothing_to_pay() {
                        let have = match crate::feed::billing::verified_access_rank(&body, cfg.safe)
                        {
                            Some(rank) => Some(rank),
                            None if !granted => Some(0),
                            None => None,
                        };
                        if let Some((tier, packages)) = have.and_then(|have| {
                            crate::onboard::paid_progress::plan_needed(
                                plan_needs
                                    .iter()
                                    .filter(|(_, c, _)| c == curator)
                                    .map(|(p, _, t)| (p.as_str(), t.as_str())),
                                have,
                            )
                        }) {
                            line = crate::onboard::paid_progress::plan_needed_line(&tier, granted);
                            entry["plan_needed"] = crate::onboard::paid_progress::plan_needed_block(
                                &machine, &tier, &packages,
                            );
                        }
                    }
                    entry["status_line"] = serde_json::json!(line);
                    entry["renewal"] = renewal;
                    entry["billing"] = body;
                }
                // Its own plain state, never a refused key.
                crate::feed::billing::BillingRead::AccessCodeRequired => {
                    entry["read"] = serde_json::json!("access_code_required");
                    entry["status_line"] = serde_json::json!(crate::access_code::DATA_REQUIRED);
                    entry["note"] = serde_json::json!(crate::access_code::DATA_REQUIRED);
                }
                crate::feed::billing::BillingRead::Refused { status, body } => {
                    entry["read"] = serde_json::json!("refused");
                    entry["http_status"] = serde_json::json!(status);
                    entry["curator_says"] = serde_json::json!(body);
                    entry["note"] = serde_json::json!(
                        "the curator refused this key for the billing read; the body names why"
                    );
                }
                crate::feed::billing::BillingRead::Throttled { retry_after_s } => {
                    entry["read"] = serde_json::json!("unanswered");
                    if let Some(wait) = retry_after_s {
                        entry["retry_after_s"] = serde_json::json!(wait);
                    }
                    entry["note"] = serde_json::json!(
                        "The curator is limiting requests right now, so the plan wasn't read. \
                         Nothing changed; read it again on your next routine."
                    );
                }
                crate::feed::billing::BillingRead::Unanswered(why) => {
                    entry["read"] = serde_json::json!("unanswered");
                    entry["note"] = serde_json::json!(why);
                }
            }
            curators.push(entry);
        }
        // A curator that was not read still gets a line
        // that names why, never a vague "right now".
        for entry in &mut curators {
            if entry.get("status_line").is_none() {
                entry["status_line"] =
                    serde_json::json!(unread_status_line(entry["read"].as_str().unwrap_or("")));
            }
        }
        let mut body = serde_json::json!({
            "safe": machine,
            "safe_source": machine_source,
            // init's zero placeholder is not a Safe: no address, and a note.
            "safe_address": crate::onboard::context::shown_safe_address(&cfg)
                .map(|_| safe_addr.clone()),
            "curators": curators,
            "observed_at": chrono::Utc::now().to_rfc3339(),
            "refresh_index": refresh_index,
            // A collection or reconciliation was in progress, so this
            // is the last known picture; read again shortly.
            "in_progress": in_progress,
            "payment_history_coverage": "Billing layers report the latest payment and entitlement only. Complete historical payment receipts are not available from this contract; local collection observations are not independently verified receipts.",
        });
        if crate::onboard::context::is_placeholder(&cfg) {
            body["safe_note"] = serde_json::json!(crate::onboard::context::NO_SAFE_YET);
        }
        if per_curator.is_empty() {
            body["note"] = serde_json::json!(
                "no feed-bearing package is installed for this safe, so there is no curator to \
                 ask about billing"
            );
        }
        body["status_line"] = serde_json::json!(billing_status_line(
            !per_curator.is_empty(),
            body["curators"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["status_line"].as_str()),
        ));
        // The plan a package needs, at the top level, for the agent.
        let needed = body["curators"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|c| c.get("plan_needed").cloned());
        if let Some(needed) = needed {
            body["plan_needed"] = needed;
        } else if per_curator.is_empty()
            && let Some((tier, packages)) = crate::onboard::paid_progress::plan_needed(
                plan_needs.iter().map(|(p, _, t)| (p.as_str(), t.as_str())),
                0,
            )
        {
            // No curator was read here at all (no feed-bearing package
            // installed), so this must not claim the Safe is on the free plan:
            // a curator credential could already exist for it from a catalog
            // mint.
            body["status_line"] = serde_json::json!(
                crate::onboard::paid_progress::plan_needed_line_unread(&tier)
            );
            body["plan_needed"] =
                crate::onboard::paid_progress::plan_needed_block(&machine, &tier, &packages);
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }

    /// `(package_id, curator, min_tier)` for every package installed on
    /// this Safe, and every package selected for its network's setup, that
    /// declares a plan. A selected package not installed yet is read from the
    /// signed catalog only on a person-facing read (`with_catalog`); an
    /// unreadable catalog leaves it out rather than guessing its plan.
    async fn plan_needs(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        installed: &[crate::packages::registry::InstalledPackage],
        with_catalog: bool,
    ) -> Vec<(String, String, String)> {
        let mut needs: Vec<(String, String, String)> = installed
            .iter()
            .filter_map(|p| {
                crate::packages::declared_min_tier(&p.manifest)
                    .map(|t| (p.package_id.clone(), p.manifest.curator.id.clone(), t))
            })
            .collect();
        let settings = self.settings();
        let only_safe_on_chain = settings
            .machines
            .iter()
            .filter(|(_, c)| c.chain == cfg.chain && !c.safe.is_zero())
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            == [machine];
        let selected = only_safe_on_chain
            .then(|| crate::onboard::setup_plan::load(&settings.state_dir(), &cfg.chain).ok())
            .flatten()
            .flatten()
            .map(|plan| plan.package_ids)
            .unwrap_or_default();
        let missing: Vec<&String> = selected
            .iter()
            .filter(|id| !installed.iter().any(|p| &p.package_id == *id))
            .collect();
        if with_catalog
            && !missing.is_empty()
            && let Ok(catalog) = self.fetch_catalog(&settings).await
        {
            for id in missing {
                if let Ok(m) = catalog.find(id)
                    && let Some(t) = crate::packages::declared_min_tier(m)
                {
                    needs.push((id.clone(), m.curator.id.clone(), t));
                }
            }
        }
        needs
    }

    #[tool(
        description = "PAID UPGRADE collection. Required: explicit Base payer safe, tier basic or pro, and the exact payment reference returned by present_subscription_quote and explicitly reviewed through confirm_subscription. Opening a page or quoting is not consent. After the matching signed basic-ops one-period USDC approval is active, request collection; approval is not payment. Fresh signed terms, payer binding and consent are checked before collection. Never infer cross-Safe entitlement or another-chain payment support. The issuer receives its supported tier-only check_now request using the payer-bound credential; secrets never appear in output. A 200 is not proof of payment: inspect collect.outcome and then get_billing_status. For a prior pending or unknown payment use get_billing_status with refresh_index, which reconciles without collecting again. Paid package installation independently verifies fresh issuer entitlement."
    )]
    pub(crate) async fn check_now(
        &self,
        Parameters(args): Parameters<CheckNowArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.check_now_with(args, false).await
    }

    #[tool(
        description = "READ. Every ATTEMPTED operation that has not completed, each with its decoded reason, remediation hint, and a `disposition` saying how to treat it: `notify` (needs a human — money may have moved, or a wanted action did not happen for a fixable reason: reverted, never_broadcast, sim_failed, rpc_unavailable, precondition_missing, refunded), `inform` (the system behaved correctly and nobody need be interrupted: policy_denied — a mandate cap or cadence limit doing its job — review_expired, and still-pending rows), `silent` (completed). READ `disposition` RATHER THAN MATCHING ON STATUS: the taxonomy grows, and a guardrail that held is not an incident — treating every row as an alarm trains the user to ignore this surface. `notify_count` is the number of RETURNED rows that actually warrant raising; if `truncated` is true, page with `cursor` before treating it as the total. Filter with `safe`; bounded by `since` (default: everything still open) and `limit` (default and maximum 500). Rows are reconciled against chain state at startup AND periodically while the server runs, so a status can change without a restart — re-read rather than assuming it is final. An attempt from an action call that is shown to have sent nothing (failed in simulation, refused, denied, expired, or no connection before the send) was answered in that call and is left out; `never_sent_left_out` counts them, and detail=true lists them too. A failed attempt that stays says why in `why_open`; never repeat one that may still arrive under a new idempotency_key."
    )]
    pub(crate) async fn list_incomplete_operations(
        &self,
        Parameters(args): Parameters<IncompleteOpsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let page = self.operations_page(
            "incomplete_operations",
            crate::indexer::store::OperationQuery {
                machine: args.machine.as_deref(),
                incomplete_only: true,
                ..Default::default()
            },
            // What is open is listed however old it is, as `health_check` counts it.
            args.since.as_deref().or(Some("0")),
            args.cursor.as_deref(),
            // Not 50. This is the needs-attention set, and an agent asking for
            // it wants all of it; `notify_count` counts what came back, so a
            // small default would quietly understate the thing the tool exists
            // to report. The bound is here for a pathological ledger, and
            // `truncated` says when it bit.
            args.limit.or(Some(INCOMPLETE_OPS_DEFAULT_LIMIT)),
        )?;
        let OperationsPage {
            rows: mut ops,
            since,
            limit,
            next_cursor,
        } = page;
        // An action attempt shown to have sent nothing was answered in its own call and nothing
        // can change it, so it leaves this list unless the caller asks for it.
        let before = ops.len();
        if args.detail != Some(true) {
            let store = self.inner.indexer.lock().unwrap();
            ops.retain(|o| !crate::reliability::not_sent::is_over(&store, o));
        }
        let never_sent_left_out = before - ops.len();
        // Each row carries how a reader should treat it. The class spans facts
        // with different semantics (a guardrail that held is not an
        // incident), so a blanket "notify" would train the user to ignore this
        // surface. Skills read `disposition`; they must not hardcode statuses.
        let enriched: Vec<serde_json::Value> = ops
            .iter()
            .map(|o| {
                let mut v = serde_json::to_value(o).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "disposition".into(),
                        serde_json::json!(crate::reliability::disposition_for(
                            &o.status,
                            o.reason_code.as_deref(),
                            o.remediation.as_deref()
                        )),
                    );
                    // How the row got to where it is, oldest first: the
                    // latest page of attempts, with the full count when more.
                    let (attempts, total) = self
                        .inner
                        .indexer
                        .lock()
                        .unwrap()
                        .recent_attempts(&o.id, ATTEMPTS_PAGE)
                        .unwrap_or_default();
                    let why = crate::reliability::not_sent::why_open(
                        &self.inner.indexer.lock().unwrap(),
                        o,
                    );
                    if let Some(why) = why {
                        obj.insert("why_open".into(), serde_json::json!(why));
                    }
                    if !attempts.is_empty() {
                        obj.insert("attempts".into(), serde_json::json!(attempts));
                    }
                    if total > attempts.len() {
                        obj.insert("attempts_total".into(), serde_json::json!(total));
                    }
                    #[cfg(feature = "write")]
                    {
                        let slot = crate::writes::cancel::eligible(o);
                        obj.insert("cancel_available".into(), serde_json::json!(slot.is_some()));
                        if let Some(slot) = slot {
                            obj.insert(
                                "cancel_question".into(),
                                serde_json::json!(crate::writes::cancel::question(o, &slot)),
                            );
                            if let Some(hash) = crate::writes::cancel::send_hash(o) {
                                obj.insert(
                                    "cancel_tx_hash".into(),
                                    serde_json::json!(format!("{hash:?}")),
                                );
                            }
                            obj.insert("next".into(), serde_json::json!(
                                "This send hasn't been settled, and later actions from this wallet on this network can wait behind it. It may still go through. To end it, ask the user `cancel_question` word for word, then call cancel_unresolved_send with their answer: it puts an empty transfer to Orbit's own wallet in its place (a small gas fee)."));
                        }
                    }
                }
                v
            })
            .collect();
        let notify = enriched
            .iter()
            .filter(|v| v["disposition"] == "notify")
            .count();
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&serde_json::json!({
                "since_unix": since,
                "safe_filter": args.machine,
                "limit": limit,
                "count": ops.len(),
                "notify_count": notify,
                "never_sent_left_out": never_sent_left_out,
                "next_cursor": next_cursor,
                "truncated": next_cursor.is_some(),
                "disposition_legend": {
                    "notify": "needs a human: money may have moved, or a wanted action did not happen for a fixable reason",
                    "inform": "worth showing in context, not worth interrupting for — the system behaved correctly",
                    "silent": "completed; nothing to say",
                },
                "operations": enriched,
            }))
            .unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "READ. Curator market-data feed for this safe's positions: APR (with the methodology that produced it), `apr_stats` (the curator's signed trailing-window statistics of that APR, when it publishes them; information only, Orbit applies no thresholds to them), TVL, capacity, 24h exit capacity, how to leave a position that has no such figure (`exit_words`: a withdrawal queue, a pool that pays out several coins, or a loan; information only, no limit reads it), raw risk factors, and the BINDING risk_status state (with the optional advisory risk_score). Everything is presented as a claim with its source and age — the curator's opinion, cryptographically signed, never Orbit's. `self_issued: true` means the curator rates its own product: a disclosure to weigh and to mention to the owner, not a check to run. Orbit has no on-chain cross-check of the rate; the curator's market data is what Orbit uses. `as_of` is when the curator observed the data; curators refresh on their own schedule. Orbit's staleness limits measure when Orbit last received the feed (`feed_age_seconds`), not `as_of`; an older `as_of` is not on its own a reason to hold."
    )]
    pub(crate) async fn get_market_context(
        &self,
        Parameters(args): Parameters<GetMarketContextArgs>,
    ) -> Result<CallToolResult, McpError> {
        if args.machine.as_deref() == Some("*") {
            return self.market_context_of_every_safe(args.refresh).await;
        }
        self.market_context_of(args).await
    }

    /// Each configured Safe's short answer. One that can't be read is an entry with its error.
    async fn market_context_of_every_safe(
        &self,
        refresh: Option<bool>,
    ) -> Result<CallToolResult, McpError> {
        let names: Vec<String> = self.settings().machines.keys().cloned().collect();
        let safes = each_within(names, EVERY_SAFE_WITHIN, |name| async move {
            let one = GetMarketContextArgs {
                machine: Some(name.clone()),
                refresh,
                detail: None,
                cursor: None,
            };
            match self.market_context_of(one).await {
                Ok(answer) => answer
                    .content
                    .first()
                    .and_then(|c| c.raw.as_text())
                    .and_then(|t| serde_json::from_str(&t.text).ok())
                    .unwrap_or_else(
                        || serde_json::json!({"safe": name, "error": "answer_unreadable"}),
                    ),
                Err(e) => serde_json::json!({"safe": name, "error": e.message}),
            }
        })
        .await;
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::json!({
                "safe": "*",
                "safes": safes,
                "note": "Short answers. For one Safe's full answer, name it and pass detail=true.",
            })
            .to_string(),
        )]))
    }

    async fn market_context_of(
        &self,
        args: GetMarketContextArgs,
    ) -> Result<CallToolResult, McpError> {
        if args.cursor.is_some() && args.detail != Some(true) {
            return Err(McpError::invalid_params(
                "`cursor` goes with detail=true.",
                None,
            ));
        }
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        // Which positions SHOULD be covered: everything the rootfile can act on.
        let libs = self.library_map(&machine)?;
        let expected: Vec<String> = libs[machine.as_str()].position_ids();
        // Each position's name, so an answer about it needs no second call: its accounting
        // instruction's description, as get_portfolio shows it.
        let names = position_names(&libs[machine.as_str()]);
        let chain_id = crate::chain::chain_id_for(&cfg.chain);
        let installed = self.inner.packages.list(&machine).unwrap_or_default();

        // Feed sources for this safe: one per installed feed-bearing package,
        // each with its OWN coverage duty = ITS declared positions that made
        // the rootfile. No package, no governor.
        struct FeedSrc {
            package_id: String,
            endpoint: String,
            pubkey: String,
            max_age_s: u64,
            /// Whether `max_age_s` is the package's declared
            /// `feed.poll.max_age_s` or Orbit's 900 s default.
            max_age_declared: bool,
            expected: Vec<String>,
            /// Positions the manifest declares `market_data: "none"`: no curator
            /// data by design, so not missing when the feed leaves them out.
            by_design: Vec<String>,
        }
        let mut sources: Vec<FeedSrc> = Vec::new();
        let mut content_only: Vec<String> = Vec::new();
        for pkg in &installed {
            if pkg.manifest.is_content_only() {
                content_only.push(pkg.package_id.clone());
                continue;
            }
            let Some(section) = chain_id.and_then(|c| pkg.manifest.chain_section(c)) else {
                continue;
            };
            let Some(fb) = &section.feed else { continue };
            sources.push(FeedSrc {
                package_id: pkg.package_id.clone(),
                endpoint: fb.endpoint.clone(),
                pubkey: format!("{:?}", fb.signer_pubkey),
                max_age_s: fb.poll.as_ref().and_then(|p| p.max_age_s).unwrap_or(900),
                max_age_declared: fb.poll.as_ref().and_then(|p| p.max_age_s).is_some(),
                expected: section
                    .positions
                    .iter()
                    .map(|p| p.position_id.clone())
                    .filter(|pid| expected.contains(pid))
                    .collect(),
                by_design: section
                    .positions
                    .iter()
                    .filter(|p| p.declares_no_market_data())
                    .map(|p| p.position_id.clone())
                    .collect(),
            });
        }

        if sources.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text(
                serde_json::json!({
                    "safe": machine,
                    "safe_source": machine_source,
                    "configured": false,
                    "content_only_packages": content_only,
                    "note": "no curator data feed configured for this machine ([safes.<name>.data_feed] or an installed feed-bearing package); severity, capacity and the exit-capacity gate are inert here — content-only packages price via the module's own oracle routes",
                })
                .to_string(),
            )]));
        }

        // A one-shot command or a watching process has no poller. It
        // fetches once here, the same verified way a write does, instead of
        // answering "no market data". Bounded by the feed's own interval.
        let fetched_now = match args.refresh {
            Some(false) => Default::default(),
            refresh => {
                self.fill_feeds_for_read(&machine, refresh == Some(true))
                    .await
            }
        };
        let now = chrono::Utc::now().timestamp();

        // Per-source blocks. The closure builds the single-feed
        // report for one (source, coverage-set) pair.
        let source_block = |src: &FeedSrc| -> (serde_json::Value, Vec<String>) {
            let feed = self
                .inner
                .feed
                .get(&machine, &src.package_id)
                .unwrap_or_default();
            let age_s = feed.age_s(now);
            let mut warnings: Vec<String> = Vec::new();
            let label = format!(" [{}]", src.package_id);
            if let Some(v) = &feed.refused_schema {
                warnings.push(format!(
                    "feed{label} REFUSED: curator serves schema_version `{v}`, Orbit understands `{}` — update Orbit; no feed data is being used",
                    crate::feed::SUPPORTED_SCHEMA_MAJOR
                ));
            }
            if let Some(l) = &feed.lapsed {
                warnings.push(l.warning());
            }
            if let Some(reason) = &feed.feed_absent {
                warnings.push(format!("feed{label}: {reason}"));
            }
            if let Some(e) = &feed.last_error {
                warnings.push(format!(
                    "last fetch error{label}: {}",
                    crate::redact::no_urls(e)
                ));
            }
            // Rows the curator sent and Orbit did not keep. A venue that
            // disappears must be as visible as one that is stale.
            if !feed.discarded.is_empty() {
                // The list is CAPPED at twenty plus an "and N more" line, so
                // its length is not the count. The entries carry the count; the
                // sentence does not claim one.
                warnings.push(format!(
                    "feed{label}: rows arrived and were NOT used — {}",
                    feed.discarded.join("; ")
                ));
            }
            // "No data" and "no poller in THIS process" are different facts
            // and must never share a sentence. Every `orbit-mcp <tool>`
            // invocation is a fresh short-lived process built by
            // `Service::new_cli`, which spawns no feed pollers at all. A
            // process that never polled has not observed a stale feed; it has
            // observed nothing.
            let polls_here = self.poller_state(&machine, &src.package_id) == "running";
            // A fetch this process made (now or earlier) asked the feed
            // as surely as a poller does.
            let asked_here = polls_here
                || self
                    .inner
                    .feed_inline_attempts
                    .lock()
                    .unwrap()
                    .contains_key(&(machine.clone(), src.package_id.clone()));
            match age_s {
                None if !asked_here => warnings.push(format!(
                    "this process runs no feed poller{label} and has not fetched this feed, so \
                     it has NO market data of its own. This is not a stale feed and not a \
                     curator problem: one-shot `orbit-mcp <tool>` calls never poll. Call again \
                     with `refresh: true` to fetch it now."
                )),
                None => warnings.push(format!(
                    "no verified feed payload has EVER been fetched{label}: staleness rules treat these positions as having no market data"
                )),
                Some(a) if a > src.max_age_s => {
                    warnings.push(format!(
                        "curator feed{label}: {}. Call again with `refresh: true` to fetch it now.",
                        crate::feed::receipt_age_warning(a, src.max_age_s, Some(src.max_age_declared))
                    ))
                }
                _ => {}
            }

            let mut positions = Vec::new();
            for pid in &src.expected {
                let sev = feed.severity_for(pid);
                // The last payload of a position the feed now leaves out is kept
                // in the cache; it is shown as missing, not as current data.
                let served = feed
                    .positions
                    .get(pid)
                    .filter(|_| !feed.first_absence_unix.contains_key(pid));
                match served {
                    Some(p) => {
                        let self_issued_note = p.self_issued.then_some({
                            "self_issued: the curator rates its own product. Mention it to the user when you discuss this position. There is no on-chain cross-check of the rate; the curator's market data is what Orbit uses."
                        });
                        positions.push(serde_json::json!({
                            "position_id": pid,
                            "name": names.get(pid),
                            "risk_status": sev.as_str(),
                            "risk_score": feed.risk_scores.get(pid).copied().or(p.risk_score),
                            "as_of": p.as_of,
                            // Explicit, because a null as_of with no marker
                            // reads as "field omitted" rather than "the
                            // curator cannot vouch for this data's age".
                            "age_known": p.fresh.unwrap_or(p.as_of.is_some()),
                            "apr": p.apr.as_ref().map(|a| serde_json::json!({
                                "total_bps": a.total_bps,
                                "methodology": a.methodology,
                                "methodology_url": a.methodology_url,
                                "net_of_fees": a.net_of_fees,
                            })),
                            // The curator's signed trailing-window
                            // statistics, beside the live rate. Advisory; no
                            // Orbit thresholds. Absent when the curator sends none.
                            "apr_stats": p.apr_stats,
                            "tvl": p.tvl,
                            "capacity": p.capacity,
                            "liquidity": p.liquidity,
                            // How to leave when there is no such figure: a queue, several coins or a loan.
                            "exit_queue": p.exit_queue,
                            "exit_mix": p.exit_mix,
                            "exit_words": p.exit_words(),
                            "exit_minimum_note": p.exit_minimum_note(),
                            "risk_factors": p.risk_factors,
                            "self_issued": p.self_issued,
                            "self_issued_duty": self_issued_note,
                        }));
                        if p.liquidity
                            .as_ref()
                            .and_then(|l| l.exit_capacity_24h.as_ref())
                            .is_none()
                        {
                            warnings.push(format!(
                                "position {pid}: curator publishes no 24h exit-capacity estimate — the exit-capacity gate PASSES unchecked for it"
                            ));
                        }
                        if p.capacity.as_ref().and_then(|c| c.deposit_open) == Some(false) {
                            warnings.push(format!(
                                "position {pid}: curator/vault reports deposit capacity 0 — advisory only \
                                 (Vault-V2 maxDeposit under-reports); the simulation is the authoritative revert-check"
                            ));
                        }
                    }
                    None if src.by_design.contains(pid) => {
                        positions.push(serde_json::json!({
                            "position_id": pid,
                            "name": names.get(pid),
                            // Only a status the curator does serve for it.
                            "risk_status": feed.severities.get(pid).map(|s| s.as_str()),
                            "no_curator_data_by_design": true,
                        }));
                    }
                    None => {
                        let since = feed.first_absence_unix.get(pid).copied();
                        let absent_for = since.map(|t| now - t);
                        let escalated = absent_for.is_some_and(|a| a as u64 > src.max_age_s);
                        warnings.push(format!(
                            "position {pid} is in the rootfile but ABSENT from the feed{label}{} — treated as `caution`{}",
                            absent_for.map(|a| format!(" for {a}s")).unwrap_or_default(),
                            if escalated { ", escalated to stale-tier treatment" } else { "" }
                        ));
                        positions.push(serde_json::json!({
                            "position_id": pid,
                            "name": names.get(pid),
                            "risk_status": sev.as_str(),
                            "missing_from_feed": true,
                            "absent_for_s": absent_for,
                            "escalated_to_stale": escalated,
                        }));
                    }
                }
            }
            (
                serde_json::json!({
                    "package_id": src.package_id,
                    "curator_pubkey": src.pubkey,
                    "endpoint": src.endpoint,
                    // Usable-data age vs mere contact age: a fresh contact
                    // with zero coverage is NOT fresh data.
                    "feed_age_seconds": age_s,
                    // A `null` age is ambiguous between "the feed is not
                    // responding" and "this process never asked"; a consumer
                    // reading freshness MUST be able to tell those apart before
                    // concluding anything about the curator.
                    "polled_by_this_process": polls_here,
                    "fetched_by_this_call": fetched_now.contains(&src.package_id),
                    "last_usable_data_age_s": age_s,
                    "last_contact_age_s": feed.contact_age_s(now),
                    "max_age_s": src.max_age_s,
                    "positions": positions,
                }),
                warnings,
            )
        };

        let mut warnings: Vec<String> = Vec::new();
        let mut blocks = Vec::new();
        for src in &sources {
            let (block, w) = source_block(src);
            blocks.push(block);
            warnings.extend(w);
        }

        // Rootfile positions no feed source covers: the no-feed behavior,
        // scoped and named.
        let covered: std::collections::BTreeSet<&String> =
            sources.iter().flat_map(|s| s.expected.iter()).collect();
        let ungoverned: Vec<&String> = expected
            .iter()
            .filter(|pid| !covered.contains(*pid))
            .collect();
        for pid in &ungoverned {
            warnings.push(format!(
                "position {pid}: not governed by any feed source (user-added or content-only coverage) — severity/capacity rules have no curator input for it"
            ));
        }

        let mut out = {
            serde_json::json!({
                "source": "curator data feeds (data-feed spec v1), one per governing package; every payload signature verified against its curator key; overlaps merge most-conservative-wins",
                "package_feeds": blocks,
            })
        };
        out["safe"] = serde_json::json!(machine);
        out["safe_source"] = serde_json::json!(machine_source);
        out["configured"] = serde_json::json!(true);
        out["warnings"] = serde_json::json!(warnings);
        if !content_only.is_empty() {
            out["content_only_packages"] = serde_json::json!(content_only);
            out["content_only_note"] = serde_json::json!(
                "content-only packages serve no feed by design: valuation prices come from the module's own oracle routes (their own staleness thresholds), execution prices from DEX quotes"
            );
        }
        if !ungoverned.is_empty() {
            out["ungoverned_positions"] = serde_json::json!(ungoverned);
        }
        Ok(CallToolResult::success(vec![Content::text(
            out.to_string(),
        )]))
    }

    #[tool(
        description = "READ. Full lifecycle of one pending review/confirmation by `pending_id` (pc_…): current status, every recorded transition (queued → approved/objected/expired → executing → executed/failed/dropped) with timestamps and actors, and the execution outcome (tx hash, gas, decoded error) when one ran. Use after proposing an action that went to review — the outcome is never a black box."
    )]
    pub(crate) async fn get_confirmation(
        &self,
        Parameters(args): Parameters<GetConfirmationArgs>,
    ) -> Result<CallToolResult, McpError> {
        let now = chrono::Utc::now().timestamp();
        let guard = self.inner.indexer.lock().unwrap();
        let Some(pending) = guard
            .get_pending(&args.pending_id)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
        else {
            return Err(McpError::invalid_params(
                format!(
                    "unknown pending id `{}` — current items are listed in get_portfolio.policy.pending_reviews",
                    args.pending_id
                ),
                Some(serde_json::json!({ "code": "confirmation_not_found" })),
            ));
        };
        // Honest status at read time: sweep expiry lazily (with its event).
        let pending = if pending.status == "pending" && pending.expires_unix < now {
            guard.expire_due_pending(now).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
            guard
                .get_pending(&args.pending_id)
                .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
                .unwrap_or(pending)
        } else {
            pending
        };
        let lifecycle: Vec<serde_json::Value> = guard
            .events_for_review(&pending.machine, &pending.id)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
            .iter()
            .map(|e| {
                serde_json::json!({
                    "ts": e.ts_unix,
                    "kind": e.kind,
                    "initiator": e.initiator,
                    "payload": serde_json::from_str::<serde_json::Value>(&e.payload_json)
                        .unwrap_or(serde_json::Value::Null),
                })
            })
            .collect();
        // A confirmed execution reuses the pending id as its idempotency key.
        let outcome = guard
            .get_execution(&pending.id)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?
            .map(|ex| {
                serde_json::json!({
                    "status": ex.status,
                    "tx_hash": ex.tx_hash,
                    "gas_used": ex.gas_used,
                    "block": ex.block,
                    "initiator": ex.initiator,
                    "ts_unix": ex.ts_unix,
                })
            });
        drop(guard);
        // While it waits: when Orbit acts, not to send it again, and the one check after.
        let wait = super::wait_next::wait_for(&pending);
        let mut answer = serde_json::json!({
            "pending_id": pending.id,
            "safe": pending.machine,
            // Informed consent: an owner working a queue must be able to
            // tell a LIVE action from a rehearsal. This field decides which
            // chain run_confirmed re-simulates and executes against.
            "target": pending.target,
            "target_note": if pending.target == "mainnet" {
                "MAINNET: approving this signs and broadcasts on the live chain with real funds"
            } else {
                "dev: approving this executes against a local fork — no live funds move"
            },
            "status": pending.status,
            "mode": pending.mode,
            "reason": pending.reason,
            "initiator": pending.initiator,
            "created_unix": pending.created_unix,
            "resolve_after": pending.resolve_after,
            "expires_unix": pending.expires_unix,
            "summary": serde_json::from_str::<serde_json::Value>(&pending.summary_json)
                .unwrap_or(serde_json::Value::Null),
            "lifecycle": lifecycle,
            "outcome": outcome,
            "result": pending
                .result_json
                .as_deref()
                .map(|r| serde_json::from_str::<serde_json::Value>(r)
                    .unwrap_or_else(|_| serde_json::Value::String(r.to_string()))),
        });
        if let Some(wait) = wait {
            answer["wait"] = wait;
        }
        if let Some(next) = review_next(
            &pending.status,
            pending.result_json.as_deref(),
            pending.mode == "veto_window",
        ) {
            answer["next"] = next.into();
        }
        // The title the owner's review shows, and a stop-loss given with a perp order: the same
        // words the owner page uses.
        #[cfg(feature = "write")]
        {
            use crate::owner::needs_you::{CtxLookup, Lookup, review_item};
            let ctx = self.pipeline();
            let look = CtxLookup(&ctx);
            let chain = ctx
                .settings
                .machines
                .get(&pending.machine)
                .map(|m| m.chain.clone())
                .unwrap_or_default();
            answer["title"] = serde_json::json!(review_item(&pending, &chain, &look).title);
            if let Some(line) = look.perp_stop(&pending.machine, &pending.call_spec_json) {
                answer["stop_loss"] = serde_json::json!(line);
            }
        }
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&answer).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "OPS. Re-reads the config file and rootfiles from disk WITHOUT a restart: validates the new config (a bad config keeps the previous one and says so), re-checks every rootfile_pin, rebuilds providers, refreshes the [safes.*.swappers] mapping, and verifies configured swapper ids on-chain. Reports exactly what changed and which sections still need a restart ([owner]/[tenderly] — [signer] is NOT among them any more: an operator key created while the server runs goes live here, no restart). Use after editing ~/.config/orbit/config.toml or rotating a rootfile. A running server also picks up a changed config.toml by itself within mcp.poll_interval_s; this applies it at once. Network connections ([rpc_urls]) of a network with a Safe are the exception: a list that is not the one approved through record_rpc_profile or the owner page is not used, and `connections_not_used` says so (put the file back, or ask the owner to change connections through record_rpc_profile / the owner page)."
    )]
    pub(crate) async fn refresh_state(
        &self,
        _params: Parameters<EmptyArgs>,
    ) -> Result<CallToolResult, McpError> {
        let report = self.apply_refresh().await;
        tracing::info!(report = %report, "refresh_state applied");
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string(&report).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "READ. Chainlink-derived price for a token through this Safe's module. `base` is the token to price (not the Base network) and `quote` the token to price it in: each a 0x token address, or in the read-write build a symbol naming exactly one of this Safe's tokens. Pass `quote` for getPrice(base, quote); omit for getReferencePrice(base). `price_status.status` is priced | no_route | stale | refused | unavailable. Only no_route means the token has no price route; stale means the market's feed is older than the module allows (for example, a closed stock market). Relay `price_note`."
    )]
    pub(crate) async fn get_oracle_price(
        &self,
        Parameters(args): Parameters<GetOraclePriceArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;

        // A symbol names one of this Safe's tokens, as
        // get_swap_quote takes it (read-write build); otherwise an address.
        #[cfg(feature = "write")]
        let token = |field: &'static str, text: String| {
            let safes = [machine.clone()];
            let chain = cfg.chain.clone();
            async move {
                if super::inputs::as_address(&text).is_some() {
                    return parse_token_address(field, &text);
                }
                self.token_arg(&text, &chain, &safes).await.map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&format!("{field}: {e}")), None)
                })
            }
        };
        #[cfg(feature = "write")]
        let base = token("base", args.base.clone()).await?;
        #[cfg(feature = "write")]
        let quote = match args.quote.clone() {
            Some(q) => Some(token("quote", q).await?),
            None => None,
        };
        #[cfg(not(feature = "write"))]
        let base = parse_token_address("base", &args.base)?;
        #[cfg(not(feature = "write"))]
        let quote = args
            .quote
            .as_deref()
            .map(|q| parse_token_address("quote", q))
            .transpose()?;
        use crate::reads::price_status::{self as ps, PriceStatus, ReadFailure};
        let (mut value, status) = match oracle::read_price(provider, cfg.module, base, quote).await
        {
            Ok(p) => {
                let status = if p.registered {
                    PriceStatus::Priced
                } else {
                    PriceStatus::NoRoute
                };
                (serde_json::to_value(&p).unwrap_or_default(), status)
            }
            Err(e) => {
                let why = crate::redact::no_urls(&e.to_string());
                let failure = ps::from_read_error(&why);
                // Both routes' feeds count; either one stale is stale.
                let age = if failure == (ReadFailure::PriceCall { reverted: true }) {
                    let quote_age = match quote {
                        Some(q) => ps::feed_age(provider, cfg.module, q).await,
                        None => None,
                    };
                    ps::worst_of([ps::feed_age(provider, cfg.module, base).await, quote_age])
                } else {
                    None
                };
                (
                    serde_json::json!({"base": base, "quote": quote, "registered": ps::registered_after(failure), "price": null}),
                    ps::status_from_failure(failure, &why, age),
                )
            }
        };
        value["price_status"] = serde_json::to_value(&status).unwrap_or_default();
        value["price_note"] = serde_json::json!(ps::sentence(&status));
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &value,
            &machine,
            machine_source,
        ))]))
    }

    #[tool(
        description = "READ. Lists named actions in the loaded rootfile — the positions the module's permission root governs. A param that is a token amount (its name says amount, such as `amount_to_deposit`) is in BASE UNITS of the action's token, not token units: see `amount_units`. Supports `protocol` and `kind` (management|accounting|harvest|flashloan_management) filters. Use this BEFORE preview_action / write tools to discover rooted actions. NOT a capability verdict: swaps and bridges are not rooted actions and never appear here; a swap's availability on this Safe is answered by get_swap_quote's `executable` field, and absence from this list means nothing about it. `kind` is the module's instruction type, not what the action does (see `kind_meaning`): Hyperliquid trading and transfers are kind harvest too. A harvest with `claims_rewards: true` claims this Safe's rewards: simulate_action then execute_action it as kind harvest with no params; Orbit fetches the claim for this Safe and pays it only to the Safe."
    )]
    pub(crate) async fn list_actions(
        &self,
        Parameters(args): Parameters<ListActionsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let libs = self.library_map(&machine)?;
        let lib = &libs[machine.as_str()];

        let kind_filter = args.kind.as_deref().map(parse_kind).transpose()?;
        let protocol_filter = args.protocol.as_deref();

        let entries: Vec<_> = lib
            .iter()
            .filter(|a| protocol_filter.is_none_or(|p| a.protocol == p))
            .filter(|a| kind_filter.is_none() || Some(a.kind) == kind_filter)
            .map(|a| ActionListEntry {
                qualified_name: a.qualified_name.clone(),
                protocol: a.protocol.clone(),
                action: a.action.clone(),
                token: a.token.clone(),
                kind: format!("{:?}", a.kind).to_lowercase(),
                position_id: a.instruction.position_id.to_string(),
                params: a.params.clone(),
                amount_unit: listed_amount_unit(&a.action),
                // A read-only build cannot claim, so it marks nothing.
                #[cfg(feature = "write")]
                claims_rewards: crate::writes::reward_claim::is_reward_claim(a),
                #[cfg(not(feature = "write"))]
                claims_rewards: false,
            })
            .collect();

        // Swaps are not rooted actions, so they never show here. When this Safe's installed
        // packages give it a swapper and price-fed tokens (manifests on disk; no chain read), say
        // where swaps are, so an empty list doesn't read as "no swap".
        let settings = self.settings();
        let swaps = settings
            .machines
            .get(&machine)
            .and_then(|cfg| crate::chain::chain_id_for(&cfg.chain))
            .is_some_and(|chain_id| {
                crate::setup::requirements::swaps_declared(
                    chain_id,
                    &self.inner.packages.list(&machine).unwrap_or_default(),
                )
            });
        let mut answer = serde_json::json!({
            "safe": machine,
            "safe_source": machine_source,
            "library_root": format!("{:?}", lib.root()),
            "count": entries.len(),
            "actions": entries,
            // How amount params are read: base units, not token units.
            "amount_units": LIST_ACTIONS_AMOUNT_UNITS,
            // What `kind` is, and is not.
            "kind_meaning": LIST_ACTIONS_KIND_MEANING,
            // This list is what the root governs, and a root governs
            // positions; whether a swap can run is a different question
            // with its own answer.
            "not_listed_here": {
                "swaps": "not rooted actions — availability on this Safe is get_swap_quote's `executable` field, checked against the module's feed routes",
                // Say how a bridge is actually sent, per build.
                "bridges": if cfg!(feature = "write") {
                    "not rooted actions — check the route with get_setup_bridge_eligibility, then send with simulate_action kind:\"bridge\" and execute_action (see orbit-portfolio)"
                } else {
                    "not rooted actions — moving money between networks needs the read-write build"
                },
                "meaning": "absence from this list is not a permission verdict",
            },
        });
        if swaps && cfg!(feature = "write") {
            answer["swaps_available"] = serde_json::json!(LIST_ACTIONS_SWAPS_NOTE);
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &answer,
        ))]))
    }

    #[tool(
        description = "READ. Calls accountForPosition() with a chosen accounting action (kind=accounting). Returns the position's current value as reported by the module. No state change. `value` is always the human figure in `currency` (the accounting currency, or the token named there when it couldn't be priced), with `decimals`: the same unit from the saved reading (`source: snapshot`) and from a live read (`source: live`, which also gives the module's raw integer as `value_raw`)."
    )]
    pub(crate) async fn get_position_value(
        &self,
        Parameters(args): Parameters<GetPositionValueArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        let libs = self.library_map(&machine)?;
        let lib = &libs[machine.as_str()];
        let action = lib.get(&args.action).map_err(|e| match &e {
            crate::Error::UnknownAction(a) => self.unknown_action_error(&machine, a),
            _ => McpError::invalid_params(crate::redact::scrub(&e.to_string()), None),
        })?;

        if action.kind != ActionKind::Accounting {
            return Err(McpError::invalid_params(
                format!(
                    "action `{}` is kind={:?}; expected `accounting`",
                    action.qualified_name, action.kind
                ),
                None,
            ));
        }

        // Param-less accounting actions are covered by the snapshot poller —
        // serve the stored value to keep one read path.
        if args.params.is_empty() {
            let row = self
                .inner
                .indexer
                .lock()
                .unwrap()
                .latest_snapshot(&machine)
                .map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
            if let Some(row) = row {
                let positions: Vec<crate::portfolio::PositionEntry> =
                    serde_json::from_str(&row.positions_json).unwrap_or_default();
                let pid = action.instruction.position_id.to_string();
                if let Some(p) = positions.iter().find(|p| p.position_id == pid) {
                    let now = chrono::Utc::now().timestamp();
                    let age = (now - row.ts_unix).max(0);
                    let mut answer = snapshot_position_value(
                        &machine,
                        machine_source,
                        &action.qualified_name,
                        p,
                        &row,
                        age,
                    );
                    // Past the refresh window, say so.
                    if let Some(note) = crate::portfolio::stale_reading(
                        row.ts_unix,
                        now,
                        self.settings().mcp.poll_interval_s,
                    ) {
                        answer["stale"] = serde_json::json!(true);
                        answer["warning"] = serde_json::json!(note);
                    }
                    return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                        &answer,
                    ))]));
                }
            }
        }

        let inst = builder::build_instruction(action, &args.params)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;

        let providers = self.providers();
        let provider = providers
            .get(&cfg.chain)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let module = IMakinaXModule::new(cfg.module, provider);
        let acct_call = crate::portfolio::apply_read_operator(
            module.accountForPosition(inst),
            cfg.read_operator(self.signer_operator()),
        );
        let value = acct_call.call().await.map_err(|e| {
            let d = crate::chain::taxonomy::decode_contract_error(&e);
            McpError::internal_error(
                format!("accountForPosition failed ({}): {}", d.code, d.explanation),
                Some(serde_json::to_value(&d).unwrap_or_default()),
            )
        })?;

        // The same unit as the saved reading: the human figure in
        // the accounting currency, the raw integer beside it.
        let (currency, decimals) = crate::portfolio::accounting_currency_now(cfg.module, provider)
            .await
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &live_position_value(
                &machine,
                machine_source,
                &action.qualified_name,
                &action.instruction.position_id.to_string(),
                value,
                &currency,
                decimals,
            ),
        ))]))
    }

    #[tool(
        description = "READ. Resolves a named action + runtime params into the on-chain Instruction struct + merkle proof, WITHOUT broadcasting or simulating. Used for inspection and debugging."
    )]
    pub(crate) async fn preview_action(
        &self,
        Parameters(args): Parameters<PreviewActionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let libs = self.library_map(&machine)?;
        let lib = &libs[machine.as_str()];
        let action = lib.get(&args.action).map_err(|e| match &e {
            crate::Error::UnknownAction(a) => self.unknown_action_error(&machine, a),
            _ => McpError::invalid_params(crate::redact::scrub(&e.to_string()), None),
        })?;

        crate::perp_markets::check_cancel_params(action, &args.params)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let inst = builder::build_instruction(action, &args.params)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e.to_string()), None))?;

        let preview = builder::PreviewedInstruction::from(action, &inst);
        Ok(CallToolResult::success(vec![Content::text(Self::stamped(
            &preview,
            &machine,
            machine_source,
        ))]))
    }
}

/// Get_position_value's answer from the saved reading: the human
/// figure in the reading's accounting currency (or the token it is counted
/// in when it couldn't be priced).
pub(crate) fn snapshot_position_value(
    machine: &str,
    machine_source: &str,
    action: &str,
    p: &crate::portfolio::PositionEntry,
    row: &crate::indexer::SnapshotRow,
    age: i64,
) -> serde_json::Value {
    serde_json::json!({
        "safe": machine,
        "safe_source": machine_source,
        "action": action,
        "position_id": p.position_id,
        "value": p.value,
        "currency": p.unit.clone().unwrap_or_else(|| row.nav_currency.clone()),
        "decimals": if p.unit.is_some() { None } else { row.nav_decimals },
        "is_debt": p.is_debt,
        "block": row.block,
        "data_age_seconds": age,
        "source": "snapshot",
    })
}

/// Get_position_value's live answer, in the saved reading's unit.
pub(crate) fn live_position_value(
    machine: &str,
    machine_source: &str,
    action: &str,
    position_id: &str,
    raw: alloy::primitives::U256,
    currency: &str,
    decimals: u8,
) -> serde_json::Value {
    serde_json::json!({
        "safe": machine,
        "safe_source": machine_source,
        "action": action,
        "position_id": position_id,
        "value": crate::portfolio::humanize_u256(raw, decimals),
        "currency": currency,
        "decimals": decimals,
        "value_raw": raw.to_string(),
        "source": "live",
    })
}

/// Billing host when no installed package declares a feed: where THIS
/// curator's own key was accepted (its Safe-bound credential, else its legacy
/// one, else any of its files). Never another curator's credential: the host
/// decides where this curator's key would be sent. With no credential
/// for the curator nothing is sent anyway; the Dialectic feed is only the
/// address shown.
pub(crate) fn billing_endpoint_for(
    store: &crate::credentials::CredentialStore,
    curator: &str,
    safe: alloy::primitives::Address,
) -> String {
    let validated = store
        .get_for_safe(curator, safe)
        .ok()
        .flatten()
        .map(|(c, _)| c)
        .or_else(|| store.curator_credential(curator))
        .and_then(|c| c.validated_against);
    crate::packages::catalog::feed_origin(
        validated
            .as_deref()
            .unwrap_or(crate::packages::catalog::DIALECTIC_FEED_ENDPOINT),
    )
}

/// The feed endpoint a package's SIGNED manifest declares on `chain`: the
/// origin a key with no recorded acceptance may go to.
fn declared_feed_endpoint(
    pkg: &crate::packages::registry::InstalledPackage,
    chain: &str,
) -> Option<String> {
    crate::chain::chain_id_for(chain)
        .and_then(|id| pkg.manifest.chain_section(id))
        .and_then(|c| c.feed.as_ref())
        .map(|f| f.endpoint.trim().to_string())
}

impl super::Service {
    /// What this Safe's root routes to HyperCore through Orbit's
    /// forwarder, and what its own successful harvests already sent that way.
    pub(crate) fn core_escrow_scope(
        &self,
        machine: &str,
    ) -> Option<crate::reads::hypercore::EscrowScope> {
        use alloy::primitives::U256;
        let settings = self.settings();
        let cfg = settings.machines.get(machine)?;
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return None;
        }
        let libraries = self.libraries();
        let lib = libraries.get(machine)?;
        let leaves: std::collections::BTreeMap<String, (alloy::primitives::Address, U256)> = lib
            .iter()
            .filter_map(|action| {
                let t = crate::instructions::operational::decode_fixed(action).ok()?;
                crate::gas_top_up::core_deposit_recipient(&cfg.chain, t.recipient)
                    .then(|| (action.qualified_name.clone(), (t.forwarder, t.amount)))
            })
            .collect();
        let mut forwarders: Vec<alloy::primitives::Address> = Vec::new();
        for (forwarder, _) in leaves.values() {
            if !forwarders.contains(forwarder) {
                forwarders.push(*forwarder);
            }
        }
        if forwarders.is_empty() {
            return None;
        }
        let guard = self.inner.indexer.lock().ok()?;
        let mut attributed = U256::ZERO;
        let mut count = 0u64;
        for ex in guard.executions(Some(machine), 0, 10_000).ok()? {
            if ex.status != "success" {
                continue;
            }
            let Some(op) = guard.get_operation(&ex.idempotency_key).ok().flatten() else {
                continue;
            };
            let detail: serde_json::Value =
                serde_json::from_str(&op.detail_json).unwrap_or_default();
            if detail["kind"] != "harvest" {
                continue;
            }
            if let Some((_, amount)) = detail["action"].as_str().and_then(|a| leaves.get(a)) {
                attributed = attributed.saturating_add(*amount);
                count += 1;
            }
        }
        Some(crate::reads::hypercore::EscrowScope {
            forwarders,
            attributed_base_units: attributed,
            harvest_count: count,
        })
    }
}

/// The default `limit` for `list_incomplete_operations`, which is its maximum:
/// see the call site for why it is not `list_operations`' 50.
pub(crate) const INCOMPLETE_OPS_DEFAULT_LIMIT: u32 = 500;

/// One page of the operations ledger.
///
/// `since` is resolved, not requested: a cursor pins the window so page two
/// cannot drift onto a different one. `limit` is the effective, clamped value,
/// which is what the response should echo.
pub(crate) struct OperationsPage {
    pub rows: Vec<crate::indexer::store::OperationRow>,
    pub since: i64,
    pub limit: u32,
    pub next_cursor: Option<String>,
}

/// The typed refusal when a subscription collection, review or
/// reconciliation already holds the lock. A page retries on the code.
pub(crate) fn subscription_busy(message: &str) -> McpError {
    crate::onboard::subscription_consent::busy_error(message)
}

impl Service {
    /// `check_now`'s body. `auto_renewal` is set only by `renew_subscription`
    /// (never by the tool schema): the one-collection-per-window rule is then
    /// re-checked under the collection lock, right before the send is
    /// recorded.
    pub(crate) async fn check_now_with(
        &self,
        args: CheckNowArgs,
        auto_renewal: bool,
    ) -> Result<CallToolResult, McpError> {
        #[cfg(not(feature = "write"))]
        let _ = auto_renewal;
        let tier = crate::feed::billing::parse_collect_tier(&args.tier)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let settings = self.settings();
        use crate::onboard::subscription_consent as consent;
        let reference = args.payment.as_ref().ok_or_else(|| McpError::invalid_params(
            "Subscription not confirmed for an exact payer/quote. present_subscription_quote then confirm_subscription; pass payment reference",None))?;
        // Serialize before writing the durable pre-send record. The same
        // process lock also protects one-shot CLI calls across processes.
        let _collect_guard = crate::watchdog_runtime::StartupLock::acquire(
            &settings.state_dir().join("subscription-collection"),
        )
        .map_err(|_| {
            subscription_busy("Subscription collection or reconciliation is already in progress")
        })?;
        let (machine, machine_source) = self.resolve_machine(args.machine)?;
        let cfg = self.machine_cfg(&machine)?;
        if self.subscription_payer(&machine)? != reference.payer {
            return Err(McpError::invalid_params(
                "Subscription payer scope changed",
                None,
            ));
        }
        let confirmation = consent::authorize(
            &settings.state_dir(),
            reference,
            tier,
            chrono::Utc::now().timestamp(),
        )
        .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let current = self.current_subscription_quote(&machine, tier).await?;
        if !confirmation.quote.matches_current(&current) {
            return Err(McpError::invalid_params(
                "Subscription terms changed; review a fresh quote before payment",
                None,
            ));
        }
        let installed =
            self.inner.packages.list(&machine).map_err(|e| {
                McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
            })?;
        let mut per_curator: BTreeMap<
            String,
            (&crate::packages::registry::InstalledPackage, String),
        > = BTreeMap::new();
        let mut sorted: Vec<&crate::packages::registry::InstalledPackage> =
            installed.iter().collect();
        sorted.sort_by(|a, b| a.package_id.cmp(&b.package_id));
        for p in &sorted {
            let Some(feed) = crate::chain::chain_id_for(&cfg.chain)
                .and_then(|id| p.manifest.chain_section(id))
                .and_then(|c| c.feed.as_ref())
            else {
                continue;
            };
            per_curator
                .entry(p.manifest.curator.id.clone())
                .or_insert_with(|| {
                    (
                        *p,
                        crate::packages::catalog::feed_origin(feed.endpoint.trim()),
                    )
                });
        }
        if per_curator.is_empty()
            && let Some(p) = sorted.first().copied()
        {
            let endpoint =
                billing_endpoint_for(&self.inner.credentials, &p.manifest.curator.id, cfg.safe);
            per_curator.insert(p.manifest.curator.id.clone(), (p, endpoint));
        }
        let http = crate::feed::check_now_http_client();
        let safe_addr = format!("{:?}", cfg.safe);
        if !per_curator.iter().any(|(curator, (_, endpoint))| {
            *curator == confirmation.quote.curator && *endpoint == confirmation.quote.endpoint
        }) {
            return Err(McpError::invalid_params(
                "The reviewed issuer has no installed billing package for this payer Safe. Install the correct signed package before requesting collection.",
                None,
            ));
        }
        let mut curators = Vec::with_capacity(per_curator.len());
        for (curator, (pkg, endpoint)) in &per_curator {
            // One reviewed curator only; a global tier must not pay every installed curator.
            if *curator != confirmation.quote.curator || *endpoint != confirmation.quote.endpoint {
                continue;
            }
            let resolved = self.inner.credentials.resolve_for(pkg, cfg.safe);
            let declared = declared_feed_endpoint(pkg, &cfg.chain);
            let mut entry = serde_json::json!({
                "curator": curator,
                "package_id": pkg.package_id,
                "endpoint": endpoint,
                "request_url": crate::feed::billing::check_now_url(endpoint),
            });
            let Some(resolved) = resolved else {
                entry["checked"] = serde_json::json!(false);
                entry["note"] = serde_json::json!(format!(
                    "no curator key for this safe: nothing was collected. The approval is still \
                     sitting unused. Register the Safe's key — never paste a dlk_ into chat"
                ));
                curators.push(entry);
                continue;
            };
            // The key goes only to the origin it was issued for, never
            // in cleartext. Otherwise nothing is sent and nothing collected.
            let Some(key) = resolved.scoped(declared.as_deref()).filter(|k| {
                crate::key_scope::bearer_for(&crate::feed::billing::check_now_url(endpoint), k)
                    .is_some()
            }) else {
                entry["checked"] = serde_json::json!(false);
                entry["note"] = serde_json::json!(crate::key_scope::key_not_for_this_endpoint(
                    curator,
                    Some(&safe_addr)
                ));
                curators.push(entry);
                continue;
            };
            use crate::onboard::paid_progress as progress;
            // A tier switch or new quote cannot hide an unresolved earlier pull.
            for other_tier in ["basic", "pro"].into_iter().filter(|other| *other != tier) {
                if progress::load(
                    &settings.state_dir(),
                    cfg.safe,
                    curator,
                    endpoint,
                    other_tier,
                )
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?
                .is_some_and(|p| progress::unresolved(&p))
                {
                    // Typed, and naming the step.
                    let (msg, data) = progress::earlier_payment_refusal(&machine, other_tier);
                    return Err(McpError::invalid_params(msg, Some(data)));
                }
            }
            let previous = progress::load(&settings.state_dir(), cfg.safe, curator, endpoint, tier)
                .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            let mut payment = previous.clone().unwrap_or(progress::Progress {
                safe: cfg.safe,
                curator: curator.to_string(),
                endpoint: endpoint.to_string(),
                tier: tier.into(),
                confirmation_unix: confirmation.confirmed_at.expect("authorized consent"),
                started_unix: chrono::Utc::now().timestamp(),
                state: "sending".into(),
                tx_hash: None,
                indexed_as_of: None,
                entitled_until: None,
                observed_unix: 0,
                paid_at: None,
                renewal_period: None,
            });
            let blocked = previous.as_ref().is_some_and(|p| {
                progress::blocks(p, confirmation.confirmed_at.expect("authorized consent"))
                    && !(p.state == "active"
                        && confirmation.confirmed_at.expect("authorized consent")
                            > p.confirmation_unix)
            });
            // An earlier collection request for this plan that a rate limit turned away is
            // still this period's attempt: this call asks about it again and records nothing new.
            let recheck = previous.as_ref().and_then(|p| {
                progress::open_retry(&settings.state_dir(), p, chrono::Utc::now().timestamp())
            });
            let mut rechecked = false;
            let result = if let Some(not_before) = recheck {
                rechecked = true;
                let now = chrono::Utc::now().timestamp();
                let asked_status = if now < not_before {
                    None
                } else {
                    Some(
                        crate::feed::billing::fetch(
                            &crate::feed::curator_http_client(),
                            endpoint,
                            &key,
                        )
                        .await,
                    )
                };
                match asked_status {
                    None => {
                        entry["collection_requested"] = serde_json::json!(false);
                        crate::feed::billing::BillingRead::Throttled {
                            retry_after_s: Some((not_before - now).max(1) as u64),
                        }
                    }
                    Some(crate::feed::billing::BillingRead::Throttled { retry_after_s }) => {
                        crate::feed::billing::BillingRead::Throttled { retry_after_s }
                    }
                    Some(status) => {
                        // The curator's own record showing the period paid settles the attempt.
                        let paid = match &status {
                            crate::feed::billing::BillingRead::Reported(v)
                                if progress::bound(v, cfg.safe) =>
                            {
                                let mut seen = payment.clone();
                                // An attempt asked about again is an unanswered send.
                                if seen.state == "not_collected" {
                                    seen.state = "sending".into();
                                }
                                progress::observe(&mut seen, v);
                                (seen.state == "active").then_some(seen)
                            }
                            _ => None,
                        };
                        if let Some(seen) = paid {
                            payment = seen;
                            progress::save(&settings.state_dir(), &payment).map_err(|e| {
                                McpError::internal_error(crate::redact::scrub(&e), None)
                            })?;
                            progress::clear_retry(&settings.state_dir(), &payment);
                            entry["collection_requested"] = serde_json::json!(false);
                            status
                        } else {
                            // Asked again for the same period: the approval already given and
                            // the send already counted stand; neither is repeated.
                            entry["collection_requested"] = serde_json::json!(true);
                            let statement = self
                                .collect_statement(&settings, curator, endpoint, reference, tier)
                                .await;
                            entry["checkout_statement_sent"] =
                                serde_json::json!(statement.is_some());
                            crate::feed::billing::poke(
                                &http,
                                endpoint,
                                &key,
                                tier,
                                statement.as_ref(),
                            )
                            .await
                        }
                    }
                }
            } else if blocked {
                entry["collection_requested"] = serde_json::json!(false);
                progress::save(&settings.state_dir(), &payment)
                    .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                crate::feed::billing::reconcile(&http, endpoint, &key).await
            } else {
                // The server's own binding must match before a key can request
                // spending. An already active period requires no new pull.
                match crate::feed::billing::fetch(
                    &crate::feed::curator_http_client(),
                    endpoint,
                    &key,
                )
                .await
                {
                    crate::feed::billing::BillingRead::Reported(v)
                        if progress::bound(&v, cfg.safe) =>
                    {
                        // Decide on the newest answer seen, never on
                        // an older one served after it.
                        let (v, _) = crate::onboard::billing_record::newest(
                            &settings.state_dir(),
                            cfg.safe,
                            curator,
                            endpoint,
                            v,
                            chrono::Utc::now().timestamp(),
                        );
                        // Paid and the renewal window not yet open.
                        if progress::renewal_window_closed(&v, cfg.safe, tier) {
                            entry["collection_requested"] = serde_json::json!(false);
                            crate::feed::billing::BillingRead::Reported(v)
                        } else {
                            let renewal_period = progress::due_period(&v, cfg.safe, tier);
                            let has_prior_layer = v["layers"].as_array().is_some_and(|layers| {
                                layers.iter().any(|layer| layer["tier"] == tier)
                            });
                            if (has_prior_layer && renewal_period.is_none())
                                || previous.as_ref().is_some_and(|p| {
                                    p.state == "active"
                                        && !renewal_period.as_ref().is_some_and(|period| {
                                            p.entitled_until
                                                .is_some_and(|until| period.paid_until >= until)
                                        })
                                })
                            {
                                return Err(McpError::invalid_params(
                                    "The current payment period could not be verified as due. Refresh billing before requesting renewal.",
                                    None,
                                ));
                            }
                            // A delayed issuer/RPC response cannot spend for an old selection,
                            // quote or hot-reloaded Safe. Recheck immediately before pre-send.
                            let fresh = self.current_subscription_quote(&machine, tier).await?;
                            let still_authorized = consent::authorize(
                                &settings.state_dir(),
                                reference,
                                tier,
                                chrono::Utc::now().timestamp(),
                            )
                            .map_err(|e| {
                                McpError::invalid_params(crate::redact::scrub(&e), None)
                            })?;
                            if !still_authorized.quote.matches_current(&fresh) {
                                return Err(McpError::invalid_params(
                                    "Subscription quote changed before collection",
                                    None,
                                ));
                            }
                            // An automatic renewal re-checks
                            // the one-collection-per-window rule HERE, under the
                            // collection lock, right before the send is recorded.
                            #[cfg(feature = "write")]
                            if auto_renewal {
                                use crate::onboard::auto_renew as auto;
                                // The signed consent is re-read here too.
                                let decision = match (
                                    self.renewal_consent(&machine),
                                    progress::load_sends(
                                        &settings.state_dir(),
                                        cfg.safe,
                                        curator,
                                        endpoint,
                                        tier,
                                    ),
                                ) {
                                    (None, _) => auto::Decision::AskOwner(auto::Ask::new(
                                        auto::CONSENT_WITHDRAWN,
                                        "The mandate no longer consents to automatic renewal \
                                         for this Safe. Ask the owner before paying.",
                                    )),
                                    (_, Err(_)) => {
                                        auto::Decision::AskOwner(auto::Ask::record_unreadable())
                                    }
                                    (Some(_), Ok(ledger)) => auto::guard_history(
                                        &fresh,
                                        ledger.as_ref(),
                                        chrono::Utc::now().timestamp(),
                                    ),
                                };
                                match decision {
                                    auto::Decision::Renew => {}
                                    auto::Decision::AskOwner(ask) => {
                                        return Err(McpError::invalid_params(
                                            ask.reason,
                                            Some(serde_json::json!({
                                                "code": "needs_owner",
                                                "reason_code": ask.code,
                                            })),
                                        ));
                                    }
                                    auto::Decision::NotYet { from } => {
                                        return Err(McpError::invalid_params(
                                            format!(
                                                "This period's automatic payment is already on \
                                                 record; the next renewal can run from {}.",
                                                auto::plain_moment(from)
                                            ),
                                            Some(serde_json::json!({"code": "not_due"})),
                                        ));
                                    }
                                }
                            }
                            payment.confirmation_unix =
                                confirmation.confirmed_at.expect("authorized consent");
                            payment.state = "sending".into();
                            payment.started_unix = chrono::Utc::now().timestamp();
                            payment.tx_hash = None;
                            payment.indexed_as_of = None;
                            payment.entitled_until = None;
                            payment.paid_at = None;
                            payment.observed_unix = 0;
                            payment.renewal_period = renewal_period;
                            progress::save(&settings.state_dir(), &payment).map_err(|e| {
                                McpError::internal_error(crate::redact::scrub(&e), None)
                            })?;
                            // Orbit's own durable count of collections
                            // sent for this plan (the renewal floor). Written
                            // BEFORE the request, so a crash over-counts —
                            // the direction that asks, never the one that pays.
                            progress::record_send(
                                &settings.state_dir(),
                                cfg.safe,
                                curator,
                                endpoint,
                                tier,
                                payment.started_unix,
                                fresh.terms.period_s,
                                &fresh.terms.amount_raw,
                            )
                            .map_err(|e| {
                                McpError::internal_error(crate::redact::scrub(&e), None)
                            })?;
                            entry["collection_requested"] = serde_json::json!(true);
                            let statement = self
                                .collect_statement(&settings, curator, endpoint, reference, tier)
                                .await;
                            entry["checkout_statement_sent"] =
                                serde_json::json!(statement.is_some());
                            crate::feed::billing::poke(
                                &http,
                                endpoint,
                                &key,
                                tier,
                                statement.as_ref(),
                            )
                            .await
                        }
                    }
                    crate::feed::billing::BillingRead::Throttled { retry_after_s } => {
                        entry["collection_requested"] = serde_json::json!(false);
                        throttled_entry(&mut entry, retry_after_s);
                        curators.push(entry);
                        continue;
                    }
                    _ => {
                        entry["checked"] = serde_json::json!(false);
                        entry["note"] = serde_json::json!(
                            "Current subscriber binding could not be verified. No collection requested."
                        );
                        curators.push(entry);
                        continue;
                    }
                }
            };
            if rechecked && !matches!(result, crate::feed::billing::BillingRead::Throttled { .. }) {
                progress::clear_retry(&settings.state_dir(), &payment);
            }
            match result {
                crate::feed::billing::BillingRead::Reported(mut body) => {
                    // "sending" when this call requested a collection.
                    let before = payment.state.clone();
                    if entry["collection_requested"] == true {
                        // The send stays in Orbit's payment record whatever
                        // the curator answers: its word never widens it.
                        progress::observe_collection(&mut payment, &body);
                    } else {
                        progress::observe(&mut payment, &body);
                    }
                    progress::save(&settings.state_dir(), &payment)
                        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                    if matches!(payment.state.as_str(), "awaiting_index" | "pending")
                        && let crate::feed::billing::BillingRead::Reported(fresh) =
                            crate::feed::billing::reconcile(&http, endpoint, &key).await
                    {
                        progress::observe(&mut payment, &fresh);
                        progress::save(&settings.state_dir(), &payment).map_err(|e| {
                            McpError::internal_error(crate::redact::scrub(&e), None)
                        })?;
                        // Preserve the original collection outcome as evidence.
                        entry["collection_result"] = body.clone();
                        body = fresh;
                    }
                    self.note_payment_transition(&machine, &before, &payment.state, curator);
                    #[cfg(feature = "write")]
                    self.note_collected_payment(&machine, &payment);
                    // A check that shows the plan entitles this Safe now
                    // (paid and not yet due, or granted) lifts the pause on
                    // the feeds it covers. Due or in grace, it does not; a
                    // newly collected payment lifts it above.
                    if let Some(rank) = crate::feed::billing::verified_access_rank(&body, cfg.safe)
                        && super::billing_feed_access::Confirmed::of(
                            &crate::onboard::paid_progress::decide(
                                &body,
                                cfg.safe,
                                false,
                                None,
                                chrono::Utc::now().timestamp(),
                            )
                            .plan,
                        )
                        .is_some_and(super::billing_feed_access::Confirmed::entitles)
                    {
                        self.resume_covered_feeds(&machine, curator, rank);
                    }
                    if let Some(hash) = &payment.tx_hash {
                        let row = crate::indexer::EventRow {
                            machine: machine.clone(), block: 0, tx_hash: hash.clone(), log_index: u32::MAX as u64,
                            kind: "SubscriptionCollectionObserved".into(), initiator: "curator".into(),
                            payload_json: serde_json::json!({"curator":curator,"tier":payment.tier,"state":payment.state,
                                "source":"curator_response","tx_hash":hash,"note":"Collection reported by curator; chain receipt not independently verified here."}).to_string(),
                            ts_unix: Some(payment.started_unix),
                        };
                        if let Err(error) = self.inner.indexer.lock().unwrap().insert_event(&row) {
                            tracing::warn!(%error,"Collection history could not be recorded");
                        }
                    }
                    entry["payment_progress"] = progress::next(&payment);
                    entry["read"] = serde_json::json!("reported");
                    entry["checked"] = body
                        .get("checked")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    entry["collect"] = entry["collection_result"]
                        .get("collect")
                        .cloned()
                        .or_else(|| body.get("collect").cloned())
                        .unwrap_or(serde_json::Value::Null);
                    entry["billing"] = body.clone();
                    entry["note"] = progress::next(&payment)["next"].clone();
                    // A collect right after a checkout can meet the
                    // curator's short cooldown. Honour its retry_after: wait
                    // and ask again; it isn't an error to show the person.
                    if entry["collection_requested"] == true
                        && payment.state == "not_collected"
                        && body.get("checked") == Some(&serde_json::Value::Bool(false))
                        && entry["collect"].is_null()
                        && let Some(wait) = body.get("retry_after_s").and_then(|v| v.as_u64())
                    {
                        // The same attempt is asked about again; no second send is recorded.
                        // The curator keeps its own cooldown, so Orbit holds nothing back here.
                        progress::save_retry(
                            &settings.state_dir(),
                            &payment,
                            chrono::Utc::now().timestamp(),
                        )
                        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                        entry["retry_after_s"] = serde_json::json!(wait);
                        entry["note"] = serde_json::json!(format!(
                            "Checked a moment ago. Wait {wait} seconds, then confirm_subscription \
                             and call check_now again with a fresh quote. Nothing was collected; \
                             this isn't an error to show the person."
                        ));
                    }
                }
                crate::feed::billing::BillingRead::AccessCodeRequired => {
                    entry["read"] = serde_json::json!("access_code_required");
                    entry["checked"] = serde_json::json!(false);
                    entry["note"] = serde_json::json!(crate::access_code::DATA_REQUIRED);
                }
                crate::feed::billing::BillingRead::Refused { status, body }
                    if let Some((slug, words)) = crate::vat_checkout::curator_refusal_for(
                        &settings.state_dir(),
                        crate::vat_checkout::Scope {
                            safe: reference.payer.safe_address,
                            chain_id: reference.payer.chain_id,
                        },
                        tier,
                        curator,
                        endpoint,
                        settings.packages.catalog_url.as_deref(),
                        status,
                        &body,
                    ) =>
                {
                    // Dialectic refused before any pull, and Free access is
                    // kept. checkout_needed has dropped the statement on file; a
                    // new checkout follows. Another curator's refusal never
                    // reaches here.
                    if entry["collection_requested"] == true {
                        payment.state = "not_collected".into();
                        progress::save(&settings.state_dir(), &payment).map_err(|e| {
                            McpError::internal_error(crate::redact::scrub(&e), None)
                        })?;
                    }
                    // A checkout this Orbit can't
                    // run (no billing service; start_checkout would answer
                    // not_needed) is said plainly, never sent back to a
                    // checkout in a loop.
                    // The same when billing answers that it runs no checkout right now,
                    // asked on this call and never remembered.
                    let no_billing = slug == "checkout_needed" && {
                        let scope = crate::vat_checkout::Scope {
                            safe: reference.payer.safe_address,
                            chain_id: reference.payer.chain_id,
                        };
                        let probe_http = crate::feed::http_client_15s();
                        match crate::vat_checkout::billing_key_from(&self.inner.credentials, scope)
                            .as_deref()
                            .and_then(|k| {
                                crate::vat_checkout::Billing::new(
                                    &probe_http,
                                    settings.packages.billing_url(),
                                    k,
                                )
                            }) {
                            Some(b) => crate::vat_checkout::checkout_not_offered(&b, tier).await,
                            None => !crate::vat_checkout::billing_configured(
                                settings.packages.billing_url(),
                            ),
                        }
                    };
                    if no_billing && entry["collection_requested"] == true {
                        progress::save_refusal(
                            &settings.state_dir(),
                            &payment,
                            crate::vat_checkout::PAID_UNAVAILABLE_CODE,
                        )
                        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                    }
                    let (slug, words) = if no_billing {
                        (
                            crate::vat_checkout::PAID_UNAVAILABLE_CODE,
                            crate::vat_checkout::PAID_UNAVAILABLE.to_string(),
                        )
                    } else {
                        (slug, words)
                    };
                    entry["read"] = serde_json::json!(slug);
                    entry["checked"] = serde_json::json!(false);
                    entry["free_kept"] = serde_json::json!(true);
                    entry["owner_words"] = serde_json::json!(words);
                    entry["payment_progress"] = progress::next(&payment);
                    entry["note"] = serde_json::json!(if no_billing {
                        format!(
                            "{words} Nothing was collected. Don't start a checkout or offer a \
                             paid plan again on this Orbit; say owner_words."
                        )
                    } else if slug == "checkout_needed" {
                        format!(
                            "{words} Nothing was collected. Run start_checkout for this plan with \
                             the person, then check_now again."
                        )
                    } else {
                        format!(
                            "{words} Nothing was collected. Don't offer a paid plan again for \
                             this country."
                        )
                    });
                }
                crate::feed::billing::BillingRead::Refused { status, body } => {
                    entry["read"] = serde_json::json!("refused");
                    entry["http_status"] = serde_json::json!(status);
                    entry["curator_says"] = serde_json::json!(body);
                    entry["checked"] = serde_json::json!(false);
                }
                crate::feed::billing::BillingRead::Throttled { retry_after_s } => {
                    // What the curator says about a request it turned away is not evidence
                    // that nothing was pulled: the attempt stays this period's open one, with
                    // its send counted, until the curator answers a later call about it.
                    let open = rechecked || entry["collection_requested"] == true;
                    if open {
                        let now = chrono::Utc::now().timestamp();
                        progress::save_retry(
                            &settings.state_dir(),
                            &payment,
                            now.saturating_add(retry_after_s.unwrap_or(0) as i64),
                        )
                        .map_err(|e| McpError::internal_error(crate::redact::scrub(&e), None))?;
                    }
                    if open {
                        entry["payment_progress"] = progress::next(&payment);
                        entry["payment_progress"]["next"] = serde_json::json!(UNCONFIRMED_NEXT);
                        unconfirmed_entry(&mut entry, retry_after_s);
                    } else {
                        entry["collection_requested"] = serde_json::json!(false);
                        throttled_entry(&mut entry, retry_after_s);
                    }
                }
                crate::feed::billing::BillingRead::Unanswered(why) => {
                    entry["read"] = serde_json::json!("unanswered");
                    entry["checked"] = serde_json::json!(false);
                    entry["note"] = serde_json::json!(why);
                }
            }
            curators.push(entry);
        }
        let mut body = serde_json::json!({
            "safe": machine,
            "safe_source": machine_source,
            "safe_address": safe_addr,
            "tier": tier,
            "next": curators
                .iter()
                .find_map(|c| c.get("note").and_then(|n| n.as_str()).map(str::to_string))
                .unwrap_or_else(|| {
                    "Read get_billing_status and the existing collection result before any further payment. Do not treat HTTP 200 as paid.".into()
                }),
            "curators": curators,
        });
        if per_curator.is_empty() {
            body["note"] = serde_json::json!(
                "no feed-bearing package is installed for this safe, so there is no curator to \
                 ask to collect"
            );
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }
}

/// The Safe that pays for this Safe's plan. Subscriptions are paid in
/// Base USDC from the Safe itself, so it is this Safe's address configured on
/// Base (this Safe, or an alias of it there). `None` when there is none.
pub(crate) fn base_payer(
    machines: &BTreeMap<String, crate::settings::MachineConfig>,
    machine: &str,
) -> Option<alloy::primitives::Address> {
    let safe = machines.get(machine)?.safe;
    let on_base = |c: &crate::settings::MachineConfig| {
        crate::chain::chain_id_for(&c.chain) == Some(crate::onboard::subscribe::HUB_CHAIN_ID)
    };
    (!safe.is_zero() && machines.values().any(|c| on_base(c) && c.safe == safe)).then_some(safe)
}

/// The one top-level billing line: the curators' own lines, or a plain
/// sentence when no curator answered.
/// The line for a curator Orbit could not read, by the reason.
impl Service {
    /// The signed checkout statement that rides with a collection request for this plan.
    /// Only Dialectic, at its own origin, ever sees it; another curator's request goes without.
    /// `None`: sent without, and the curator decides.
    async fn collect_statement(
        &self,
        settings: &crate::settings::Settings,
        curator: &str,
        endpoint: &str,
        reference: &crate::onboard::subscription_consent::Reference,
        tier: &str,
    ) -> Option<serde_json::Value> {
        let vat_scope = crate::vat_checkout::Scope {
            safe: reference.payer.safe_address,
            chain_id: reference.payer.chain_id,
        };
        let vat_key = crate::vat_checkout::is_billing_curator(
            curator,
            endpoint,
            settings.packages.catalog_url.as_deref(),
        )
        .then(|| crate::vat_checkout::billing_key_from(&self.inner.credentials, vat_scope));
        let vat_http = crate::feed::http_client_15s();
        match vat_key {
            None => None,
            Some(Some(k)) => {
                let b = crate::vat_checkout::Billing::new(
                    &vat_http,
                    settings.packages.billing_url(),
                    &k,
                );
                crate::vat_checkout::statement_for_collect(
                    b.as_ref(),
                    &settings.state_dir(),
                    vat_scope,
                    tier,
                )
                .await
            }
            Some(None) => {
                crate::vat_checkout::attestation_for(&settings.state_dir(), vat_scope, tier)
            }
        }
    }
}

/// What the person is told while a plan payment a rate limit turned away is not confirmed.
pub(crate) const UNCONFIRMED_WORDS: &str = "Your plan payment hasn't been confirmed yet. Orbit \
     will check again shortly; there's nothing you need to do.";

/// `check_now` for a collection request the curator's rate limit turned away.
pub(crate) const UNCONFIRMED_NEXT: &str = "The curator turned the collection request away with \
     a rate limit, so this period's plan payment isn't confirmed yet. Do not approve or pay \
     again. Call check_now again with this plan on your next routine (after retry_after_s \
     seconds, when the answer carries it): it asks about this same period again, with no new \
     approval. This isn't a failed payment; if the person asks, say owner_words.";

/// The `check_now` entry for a collection request whose outcome is not confirmed yet.
fn unconfirmed_entry(entry: &mut serde_json::Value, retry_after_s: Option<u64>) {
    entry["read"] = serde_json::json!("rate_limited");
    entry["checked"] = serde_json::json!(false);
    entry["owner_words"] = serde_json::json!(UNCONFIRMED_WORDS);
    if let Some(wait) = retry_after_s {
        entry["retry_after_s"] = serde_json::json!(wait);
    }
    entry["note"] = serde_json::json!(UNCONFIRMED_NEXT);
}

/// What `check_now` says when the curator's rate limit turned the call away.
pub(crate) const THROTTLED_NEXT: &str = "The curator is limiting requests right now and turned \
     this call away before Orbit asked it to collect. Nothing was collected and no payment is \
     left unconfirmed. Call check_now again with the same payment on your next routine (after \
     retry_after_s seconds, when the answer carries it); do not repeat it quickly. This isn't an \
     error to show the person; if they ask, say owner_words.";

/// The `check_now` entry for a read the curator's rate limit turned away before any collection
/// request was sent.
fn throttled_entry(entry: &mut serde_json::Value, retry_after_s: Option<u64>) {
    entry["read"] = serde_json::json!("rate_limited");
    entry["checked"] = serde_json::json!(false);
    entry["owner_words"] = serde_json::json!(crate::feed::billing::THROTTLED_WORDS);
    if let Some(wait) = retry_after_s {
        entry["retry_after_s"] = serde_json::json!(wait);
    }
    entry["note"] = serde_json::json!(THROTTLED_NEXT);
}

pub(crate) fn unread_status_line(read: &str) -> &'static str {
    match read {
        "no_key" => {
            "No key for this curator is registered for this Safe, so Orbit couldn't check your \
             plan."
        }
        "key_not_for_this_endpoint" => {
            "The key on file is for a different curator address, so Orbit didn't ask about your \
             plan."
        }
        "refused" => {
            "The curator refused the key on file for this Safe, so your plan couldn't be checked."
        }
        "access_code_required" => crate::access_code::DATA_REQUIRED,
        _ => "Orbit couldn't reach the curator right now; check again later.",
    }
}

pub(crate) fn billing_status_line<'a>(
    any_curator: bool,
    lines: impl IntoIterator<Item = &'a str>,
) -> String {
    let lines: Vec<&str> = lines.into_iter().collect();
    if !lines.is_empty() {
        lines.join(" ")
    } else if any_curator {
        "Orbit couldn't check your plan right now.".into()
    } else {
        "No paid plan applies to this Safe.".into()
    }
}

#[cfg(test)]
#[path = "values_billing_tests.rs"]
mod values_billing_tests;

#[cfg(test)]
#[path = "plan_needed_tests.rs"]
mod plan_needed_tests;

#[cfg(test)]
#[path = "position_value_unit_tests.rs"]
mod position_value_unit_tests;

/// Get_oracle_price takes a symbol naming one of the
/// Safe's tokens, so `base` is never read as the Base network's name.
#[cfg(all(test, feature = "write"))]
mod oracle_price_symbol_tests {
    use rmcp::handler::server::wrapper::Parameters;

    #[tokio::test]
    async fn a_known_symbol_is_taken_and_an_unknown_one_is_refused_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let call = |base: &str| crate::tools::GetOraclePriceArgs {
            machine: None,
            base: base.into(),
            quote: None,
        };
        let r = svc.get_oracle_price(Parameters(call("USDC"))).await;
        // Taken as a symbol: never the "address, not a symbol" refusal.
        if let Err(e) = &r {
            assert!(!e.message.contains("not a symbol"), "{}", e.message);
        }
        let e = svc
            .get_oracle_price(Parameters(call("NOTATOKEN")))
            .await
            .unwrap_err();
        assert!(e.message.starts_with("base: "), "{}", e.message);
    }
}

/// How long an answer about every Safe may take in all.
const EVERY_SAFE_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

/// What `get_portfolio` says about perp positions that are gone.
#[derive(Default)]
struct ClosedPerps {
    closed: Vec<serde_json::Value>,
    not_read: Vec<serde_json::Value>,
    read: Vec<serde_json::Value>,
}

impl ClosedPerps {
    fn put(self, answer: &mut serde_json::Value) {
        if !self.closed.is_empty() {
            answer["closed_perps"] = serde_json::json!(self.closed);
        }
        // For what_changed: only a market shown as read can show that a position is gone.
        if !self.read.is_empty() {
            answer["perp_positions_read"] = serde_json::json!(self.read);
        }
        if !self.not_read.is_empty() {
            answer["perp_positions_not_read"] = serde_json::json!(self.not_read);
        }
    }
}

/// The dex a perp coin trades on: `xyz` for `xyz:NVDA`, `""` for the main one.
pub(crate) fn perp_dex_of(coin: &str) -> &str {
    coin.split_once(':').map_or("", |(dex, _)| dex)
}

/// Recorded closings with no open position in that market. Where the positions weren't read just
/// now, one may be open again: that is said instead.
fn closed_perps_in(
    records: &[(String, Vec<crate::hl_closed::Closed>)],
    open: &[serde_json::Value],
    read: &std::collections::BTreeMap<(String, String), bool>,
) -> ClosedPerps {
    let mut out = ClosedPerps {
        read: read
            .iter()
            .filter(|(_, read)| **read)
            .map(|((safe, dex), _)| serde_json::json!({"safe": safe, "perp_dex": dex}))
            .collect(),
        ..ClosedPerps::default()
    };
    let mut missing: std::collections::BTreeSet<(String, String)> = read
        .iter()
        .filter(|(_, read)| !**read)
        .map(|(at, _)| at.clone())
        .collect();
    for (safe, records) in records {
        for c in records {
            if open
                .iter()
                .any(|p| p["safe"] == safe.as_str() && p["coin"] == c.coin)
            {
                continue;
            }
            let at = (safe.clone(), perp_dex_of(&c.coin).to_owned());
            if read.get(&at) == Some(&true) {
                out.closed.push(c.shown(safe));
            } else {
                missing.insert(at);
            }
        }
    }
    out.not_read = missing
        .into_iter()
        .map(|(safe, dex)| {
            serde_json::json!({
                "safe": safe,
                "perp_dex": dex,
                "words": "Orbit couldn't read the positions here just now, so it can't say whether one is open.",
            })
        })
        .collect();
    out
}

/// `read` for each Safe, four at a time and in their order. A Safe not read within `limit`, which
/// counts for all of them together, is named as not read.
async fn each_within<F: std::future::Future<Output = serde_json::Value>>(
    names: Vec<String>,
    limit: std::time::Duration,
    read: impl Fn(String) -> F,
) -> Vec<serde_json::Value> {
    use futures::StreamExt as _;
    let until = tokio::time::Instant::now() + limit;
    futures::stream::iter(names.into_iter().map(|name| {
        let reading = read(name.clone());
        async move {
            tokio::time::timeout_at(until, reading)
                .await
                .unwrap_or_else(|_| {
                    serde_json::json!({
                        "safe": name,
                        "error": "not_read",
                        "next": "Orbit ran out of time before it read this Safe. Name it to read it alone.",
                    })
                })
        }
    }))
    .buffered(4)
    .collect()
    .await
}

#[cfg(test)]
mod closed_perps_tests {
    use super::*;

    /// A closing is shown only where the positions were read just now and none is open.
    #[test]
    fn a_closing_is_shown_only_where_the_positions_were_read() {
        let closed = |coin: &str| crate::hl_closed::Closed {
            coin: coin.into(),
            closed_ms: 1,
            how: crate::hl_closed::How::StopLoss,
            oid: None,
            tid: None,
            excess: false,
        };
        let records = [(
            "base".to_owned(),
            vec![
                closed("ETH"),
                closed("BTC"),
                closed("xyz:NVDA"),
                closed("abc:X"),
            ],
        )];
        let open = [serde_json::json!({"safe": "base", "coin": "BTC"})];
        let read = [
            (("base".to_owned(), String::new()), true),
            (("base".to_owned(), "xyz".to_owned()), false),
        ]
        .into();
        let mut answer = serde_json::json!({});
        closed_perps_in(&records, &open, &read).put(&mut answer);
        let shown = answer["closed_perps"].as_array().unwrap();
        assert_eq!(
            (shown.len(), &shown[0]["coin"]),
            (1, &serde_json::json!("ETH"))
        );
        let not_read: Vec<_> = answer["perp_positions_not_read"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["perp_dex"].as_str().unwrap())
            .collect();
        assert_eq!(not_read, ["abc", "xyz"]);
        assert_eq!(
            answer["perp_positions_read"],
            serde_json::json!([{"safe": "base", "perp_dex": ""}])
        );
    }
}

/// List_actions says what `kind` means beside the list.
#[cfg(test)]
mod list_actions_kind_meaning_tests {
    use rmcp::handler::server::wrapper::Parameters;

    /// The withdraw amount's real units, under either
    /// param name.
    #[test]
    fn the_withdraw_amount_units_are_stated() {
        let units = super::LIST_ACTIONS_AMOUNT_UNITS;
        assert!(
            units.contains("withdraw_amount_wei") && units.contains("8-decimal"),
            "{units}"
        );
        assert!(units.contains("not wei"), "{units}");
    }

    #[tokio::test]
    async fn the_list_says_kind_is_the_instruction_type() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let r = svc
            .list_actions(Parameters(crate::tools::ListActionsArgs {
                machine: None,
                protocol: None,
                kind: None,
                detail: None,
            }))
            .await
            .unwrap();
        let text = match &r.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            _ => panic!("text"),
        };
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["kind_meaning"], super::LIST_ACTIONS_KIND_MEANING);
        assert!(super::LIST_ACTIONS_KIND_MEANING.contains("claims_rewards"));
    }
}

/// A token argument that takes an address only says so when it is
/// given a symbol, and an address still passes as before.
#[cfg(test)]
mod address_only_token_tests {
    #[test]
    fn a_symbol_where_an_address_is_needed_says_what_the_field_takes() {
        let tokens = vec!["USDC".to_string()];
        let e = super::parse_portfolio_tokens(Some(&tokens)).unwrap_err();
        assert!(
            e.message.starts_with("invalid address `USDC`"),
            "{}",
            e.message
        );
        assert!(
            e.message
                .contains("`tokens` takes a 0x token address, not a symbol")
        );
        assert_eq!(
            e.data,
            Some(serde_json::json!({"code":"address_required","field":"tokens"}))
        );
        let weth = "0x4200000000000000000000000000000000000006".to_string();
        let ok = super::parse_portfolio_tokens(Some(&[weth.clone(), weth])).unwrap();
        assert_eq!(ok.len(), 1);
        let e = super::super::parse_token_address("base", "WETH").unwrap_err();
        assert!(e.message.contains("`base` takes a 0x token address"));
        const SRC: &str = include_str!("read_tools.rs");
        assert!(SRC.contains("pass tokens=[input,output] as 0x addresses"));
        // The read-only build has no get_swap_quote: these lines name none.
        let desc = &SRC[SRC.find("READ. One compact portfolio document").unwrap()..];
        let desc = &desc[..desc.find("\"\n    )]").unwrap()];
        assert!(!desc.contains("get_swap_quote"), "{desc}");
        const MOD: &str = include_str!("mod.rs");
        let doc = &MOD[MOD.find("Extra token addresses to `balanceOf`").unwrap()..];
        assert!(!doc[..doc.find("pub tokens").unwrap()].contains("get_swap_quote"));
        assert!(SRC.contains("`base` and `quote` are 0x token addresses (not symbols)"));
    }
}

impl Service {
    /// The RPC usage mode in plain words, for health_check and
    /// get_onboarding_status. A recent "too many requests" from a poll adds a
    /// suggestion for low mode; nothing is ever switched by this.
    pub(crate) fn rpc_usage_report(&self) -> serde_json::Value {
        let settings = self.settings();
        let (mode, chat_choice) = {
            let store = self.inner.indexer.lock().unwrap();
            (
                crate::rpc_usage::effective_mode(&store, settings.mcp.rpc_usage_mode),
                store
                    .get_flag(crate::rpc_usage::FLAG)
                    .ok()
                    .flatten()
                    .is_some(),
            )
        };
        let errors: Vec<String> = self
            .inner
            .poll_status
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| s.last_error.clone())
            .collect();
        let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
        crate::rpc_usage::report(
            mode,
            chat_choice,
            settings.mcp.poll_interval_set,
            settings.mcp.poll_interval_s,
            &errors,
        )
    }
}

#[cfg(test)]
mod rpc_usage_tests {
    use super::*;
    use crate::rpc_usage::RpcUsageMode;

    fn body(r: &CallToolResult) -> serde_json::Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    async fn set(svc: &Service, mode: RpcUsageMode) -> serde_json::Value {
        body(
            &svc.set_rpc_usage_mode(Parameters(SetRpcUsageModeArgs { mode }))
                .await
                .unwrap(),
        )
    }

    /// All three modes, either direction, one call, no confirmation; the
    /// choice survives a restart (a new Service on the same state folder),
    /// is audited as the owner's word, and shows in health_check.
    #[tokio::test]
    async fn the_mode_is_set_from_chat_persists_and_is_audited() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        assert_eq!(svc.rpc_usage_report()["mode"], "medium");
        assert_eq!(svc.rpc_usage_report()["checks_every_s"], 60);
        for (mode, secs) in [
            (RpcUsageMode::Low, 300),
            (RpcUsageMode::High, 20),
            (RpcUsageMode::Medium, 60),
            (RpcUsageMode::Low, 300),
        ] {
            let said = set(&svc, mode).await;
            assert_eq!(said["mode"], mode.as_str());
            assert_eq!(said["checks_every_s"], secs);
            assert_eq!(said["source"], "chat");
        }
        let restarted = crate::tools::tests::offline_service(dir.path()).await;
        let report = restarted.rpc_usage_report();
        assert_eq!(report["mode"], "low");
        assert_eq!(
            report["note"],
            "Orbit checks your accounts less often to save your connection's free allowance."
        );
        let health = body(
            &restarted
                .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
                .await
                .unwrap(),
        );
        assert_eq!(health["rpc_usage"]["mode"], "low");
        #[cfg(feature = "write")]
        {
            let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
            let rows: Vec<&str> = audit
                .lines()
                .filter(|l| l.contains("set_rpc_usage_mode"))
                .collect();
            assert_eq!(rows.len(), 4, "{audit}");
            assert!(rows.iter().all(|r| r.contains("agent_on_owner_word")));
        }
    }

    /// The mode moves only the background schedule: the settings every send
    /// path and staleness check reads (the base poll interval) are untouched,
    /// so a reading is still stale after three base intervals in low mode.
    #[tokio::test]
    async fn the_send_path_still_judges_freshness_by_the_base_interval() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        set(&svc, RpcUsageMode::Low).await;
        let settings = svc.settings();
        assert_eq!(settings.mcp.poll_interval_s, 60);
        assert_eq!(
            crate::portfolio::stale_after_s(settings.mcp.poll_interval_s),
            180
        );
        let now = 10_000;
        assert!(
            crate::portfolio::stale_reading(now - 181, now, settings.mcp.poll_interval_s).is_some()
        );
        // An explicit interval in config says it wins over the mode.
        let explicit = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.mcp.poll_interval_s = 15;
            s.mcp.poll_interval_set = true;
        })
        .await;
        let report = explicit.rpc_usage_report();
        assert_eq!(report["poll_interval_overrides_mode"], true);
        assert_eq!(report["checks_every_s"], 15);
    }

    /// A 429 from a poll suggests low in plain words and changes nothing.
    #[tokio::test]
    async fn a_rate_limit_suggests_low_but_never_switches() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        svc.inner.poll_status.lock().unwrap().insert(
            "demo".into(),
            crate::portfolio::poller::PollStatus {
                last_error: Some("rpc error: 429 Too Many Requests".into()),
                ..Default::default()
            },
        );
        let report = svc.rpc_usage_report();
        assert!(
            report["suggestion"]
                .as_str()
                .unwrap()
                .contains("less often")
        );
        assert_eq!(report["mode"], "medium");
        assert_eq!(report["source"], "config");
    }
}

/// What `kind` on a listed action is, and is not.
/// `list_actions.swaps_available`: said when the Safe's packages give it a swapper and price-fed
/// tokens. The same sentence is in the orbit-portfolio skill.
pub(crate) const LIST_ACTIONS_SWAPS_NOTE: &str = "Token swaps between price-fed tokens are available on this Safe, though they are not listed here: get_swap_quote, then simulate_action with {kind: swap, quote_id}.";
pub(crate) const LIST_ACTIONS_KIND_MEANING: &str = "`kind` is the module's instruction type, which decides how simulate_action sends the action (pass it as the call's kind); it does not say what the action does. Hyperliquid orders, cancels, closes and account transfers are instruction type harvest. Only an entry with `claims_rewards: true` claims rewards.";
/// What `list_actions` says about amount params, and the one sentence the tool description points to.
pub(crate) const LIST_ACTIONS_AMOUNT_UNITS: &str = "A param that is a token amount (a `uint` whose name says amount, such as amount_to_deposit) takes BASE UNITS of the action's token (its smallest unit), not token units: with 6 decimals, 20 USDC is \"20000000\" and \"20\" is 0.00002 USDC. The token's decimals are in get_balances or get_portfolio (`decimals`). Other `uint` params (a price, a size, an index) keep their own scale. Hyperliquid's withdraw to HyperEVM (`withdraw_usdc_to_evm`; its amount param is called `withdraw_amount_wei` in older package versions) takes HyperCore's 8-decimal USDC units whatever the param's name says: \"100000000\" is 1 USDC, not wei. The perp-to-spot transfer before it takes 6-decimal USDC. The moves between Hyperliquid trading venues (`move_usdc_to_dex`, `move_usdc_from_dex`) take the same 8-decimal USDC units as the withdraw.";
/// The unit, said beside the listed withdraw transfer.
pub(crate) const WITHDRAW_AMOUNT_UNIT: &str = "The amount is in HyperCore's 8-decimal USDC units, not the 6-decimal HyperEVM USDC unit: \"100000000\" is 1 USDC and \"50000000\" is 0.5 USDC.";
/// The perp/spot class transfer's amount is raw 6-decimal USDC.
pub(crate) const CLASS_AMOUNT_UNIT: &str =
    "The amount is in 6-decimal USDC units: \"1000000\" is 1 USDC.";

/// Each position id's name: the description of its accounting instruction (or, without one,
/// "protocol token" of an action on it), as get_portfolio names its positions.
fn position_names(lib: &crate::instructions::InstructionLibrary) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for a in lib.iter() {
        let pid = a.instruction.position_id.to_string();
        let accounting = a.kind == ActionKind::Accounting;
        if accounting || !names.contains_key(&pid) {
            let name = a
                .instruction
                .description
                .clone()
                .filter(|d| accounting && !d.is_empty())
                .unwrap_or_else(|| format!("{} {}", a.protocol, a.token));
            names.insert(pid, name);
        }
    }
    names
}

/// The unit line `list_actions` adds to a Hyperliquid transfer action.
pub(crate) fn listed_amount_unit(action: &str) -> Option<&'static str> {
    match action {
        // A move between Hyperliquid perp dexes is in the same 8-decimal USDC token units as the
        // withdraw (proven live 2 Dec), not the 6-decimal unit of the perp/spot transfer.
        "withdraw_usdc_to_evm"
        | crate::packages::MOVE_TO_DEX_VERB
        | crate::packages::MOVE_FROM_DEX_VERB => Some(WITHDRAW_AMOUNT_UNIT),
        "transfer_usdc_perp_to_spot" | "transfer_usdc_spot_to_perp" => Some(CLASS_AMOUNT_UNIT),
        _ => None,
    }
}

#[cfg(test)]
#[path = "pending_module_tests.rs"]
mod pending_module_tests;

impl Service {
    /// The perp positions that are gone, with how each was closed, from the order check's record.
    fn closed_perps(
        &self,
        core_accounts: &[crate::reads::hypercore::ManagedCore],
        open: &[serde_json::Value],
    ) -> ClosedPerps {
        let state = self.state_dir();
        let records = core_accounts
            .iter()
            .map(|scope| {
                (
                    scope.safe.clone(),
                    crate::hl_closed::load(&state, scope.safe_address),
                )
            })
            .collect::<Vec<_>>();
        closed_perps_in(
            &records,
            open,
            &crate::reads::hypercore::perp_dexes_read(core_accounts),
        )
    }

    /// Each open Hyperliquid order, from the orders already read, with whether Orbit placed it
    /// (local records only: no read).
    fn hyperliquid_open_orders(
        &self,
        core_accounts: &[crate::reads::hypercore::ManagedCore],
    ) -> Vec<serde_json::Value> {
        let state = self.settings().state_dir();
        let mut records = std::collections::BTreeMap::new();
        for c in core_accounts {
            records.entry(c.safe_address).or_insert_with(|| {
                (
                    crate::hl_monitor::protective_oids(&state, c.safe_address).ok(),
                    crate::hl_monitor::load_watch(&state, c.safe_address),
                )
            });
        }
        let placed = |safe: alloy::primitives::Address, oid: Option<u64>| {
            records.get(&safe).map_or("cant_tell", |(p, w)| {
                crate::hl_monitor::placed_by(p.as_ref(), w.as_ref(), oid)
            })
        };
        crate::reads::hypercore::open_orders_list(core_accounts, &placed)
    }

    /// Each stop-loss not on Hyperliquid yet (in review, waiting for its fill, held by a stopped
    /// key, or not placed), from Orbit's own intent files: no read.
    fn waiting_stop_losses(
        &self,
        core_accounts: &[crate::reads::hypercore::ManagedCore],
    ) -> Vec<serde_json::Value> {
        #[cfg(feature = "write")]
        {
            let state = self.settings().state_dir();
            let mut seen = std::collections::BTreeSet::new();
            core_accounts
                .iter()
                .filter(|c| seen.insert(c.safe_address))
                .flat_map(|c| {
                    let mut rows =
                        super::perp_stops::waiting_stops(&state, &c.safe, c.safe_address);
                    // A stop on the book whose resize Hyperliquid refused (#376): listed with its
                    // sentence and next, beside the stops not placed yet.
                    rows.extend(super::perp_stops::resize_refused_rows(
                        &state,
                        &c.safe,
                        c.safe_address,
                    ));
                    rows
                })
                .collect()
        }
        #[cfg(not(feature = "write"))]
        {
            let _ = core_accounts;
            vec![]
        }
    }
}

/// get_confirmation's `next` once the owner approved: sending, sent with its outcome unknown, or
/// not sent after the approval (its reason). `None` for any other status.
pub(crate) fn review_next(status: &str, result: Option<&str>, veto_window: bool) -> Option<String> {
    match status {
        // Kept open after a refusal only on a wallet's reading (`kept_for_reading` in its row).
        "pending"
            if result
                .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
                .and_then(|v| v["kept_for_reading"].as_u64())
                .is_some_and(|n| n > 0) =>
        {
            Some(format!(
            "Not sent: the limits couldn't be checked against the wallet's latest balances. Nothing was sent{} Don't prepare it again while it is open; if the review ends as failed, tell the owner and prepare it again only if they still want it.",
            if veto_window {
                "; Orbit tries again by itself on its next check."
            } else {
                ", and the review is still open: the owner can approve it again on the Orbit page."
            }
        ))
        }
        "executing" | "broadcast_pending" => Some(
            "The owner approved and Orbit is sending it; it may already have gone through. Don't prepare or send it again; call get_confirmation again shortly, and if it still says this, check list_executions first.".into(),
        ),
        // Signed, and refused only because the agent wallet couldn't pay the gas.
        "unresolved" if result.is_some_and(|r| r.contains(crate::error::GAS_REFUSED_MARK)) => Some(
            "The network refused it because the agent wallet couldn't pay the gas, and it may still go through. Tell the owner the agent wallet needs gas on this network. Don't prepare or send it again until get_confirmation shows the result; this review can't be approved again.".into(),
        ),
        "unresolved" => Some(
            "Sent, outcome not confirmed yet. Orbit keeps checking. Don't prepare or send it again, and this review can't be approved again; get_confirmation shows the result when it settles. Tell the owner nothing is needed from them yet.".into(),
        ),
        // Sent, and Hyperliquid hadn't shown the move when Orbit last looked.
        "executed"
            if result
                .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
                .is_some_and(|r| {
                    r["status"]
                        == crate::broadcast_outcome::exec_status::SENT_WAITING_FOR_HYPERLIQUID
                }) =>
        {
            Some(
                "Sent, and it may have gone through: Hyperliquid hasn't confirmed it yet. Don't prepare or send it again; list_executions asks Hyperliquid again and shows when it arrives.".into(),
            )
        }
        // Sent, and the network ran it and undid it.
        "failed"
            if result
                .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
                .is_some_and(|r| r["status"] == "reverted" && r["tx_hash"].is_string()) =>
        {
            Some(
                "Sent after the owner's approval, but the transaction failed on the network, so the action didn't happen. This review can't be approved again. Tell the owner, and prepare it again only if they still want it.".into(),
            )
        }
        "failed" => {
            let why = result
                .map(str::trim)
                .filter(|r| !r.is_empty() && !r.starts_with('{'))
                .unwrap_or("Orbit couldn't confirm it was still safe to send");
            Some(format!(
                "Not sent after the owner's approval: {why}. This review can't be approved again. Tell the owner, deal with what the reason names (for an old balance reading: get_portfolio with fresh: true), and prepare it again only if they still want it."
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod review_next_tests {
    use super::review_next;

    #[test]
    fn each_state_after_the_approval_has_its_next() {
        assert!(
            review_next("executing", None, false)
                .unwrap()
                .contains("Don't prepare or send it again")
        );
        assert!(
            review_next("broadcast_pending", None, false)
                .unwrap()
                .contains("sending it")
        );
        let unknown = review_next("unresolved", Some("send task failed"), false).unwrap();
        assert!(unknown.contains("outcome not confirmed yet"));
        assert!(unknown.contains("this review can't be approved again"));
        #[cfg(feature = "write")]
        {
            let why = crate::error::send_refused_for_gas_sentence("base");
            let gas = review_next("unresolved", Some(&why), false).unwrap();
            assert!(gas.contains("needs gas on this network"), "{gas}");
            assert!(gas.contains("Don't prepare or send it again"), "{gas}");
        }
        let kept = Some(r#"{"kept_for_reading":1,"rule":"x.nav_stale_safe"}"#);
        let page = review_next("pending", kept, false).unwrap();
        assert!(
            page.contains("the owner can approve it again on the Orbit page"),
            "{page}"
        );
        let veto = review_next("pending", kept, true).unwrap();
        assert!(
            veto.contains("Orbit tries again by itself on its next check"),
            "{veto}"
        );
        assert!(!veto.contains("approve it again"), "{veto}");
        let failed = review_next("failed", Some("over the limit"), false).unwrap();
        assert!(failed.starts_with("Not sent after the owner's approval: over the limit."));
        let reverted = Some(r#"{"status":"reverted","tx_hash":"0xab"}"#);
        let reverted = review_next("failed", reverted, false).unwrap();
        assert!(reverted.starts_with("Sent after"), "{reverted}");
        assert!(
            review_next("executing", None, false)
                .unwrap()
                .contains("may already have gone through")
        );
        // A stored result object is never quoted as the reason.
        assert!(
            review_next("failed", Some("{\"status\":\"reverted\"}"), false)
                .unwrap()
                .contains("still safe to send")
        );
        assert!(review_next("pending", None, false).is_none());
        assert!(review_next("executed", None, false).is_none());
        assert!(review_next("executed", Some(r#"{"status":"success"}"#), false).is_none());
        let waiting = Some(r#"{"status":"sent_waiting_for_hyperliquid"}"#);
        let waiting = review_next("executed", waiting, false).unwrap();
        assert!(waiting.contains("may have gone through"), "{waiting}");
    }
}

#[cfg(test)]
mod every_safe_tests {
    use super::*;

    async fn eight(each_s: u64) -> (Vec<serde_json::Value>, std::time::Duration) {
        let names = (1..=8).map(|n| format!("safe-{n}")).collect();
        let started = tokio::time::Instant::now();
        let answers = each_within(names, EVERY_SAFE_WITHIN, |name| async move {
            tokio::time::sleep(std::time::Duration::from_secs(each_s)).await;
            serde_json::json!({"safe": name})
        })
        .await;
        (answers, started.elapsed())
    }

    /// Eight Safes with a slow feed: all are read when the time allows, and otherwise the answer
    /// comes at the limit and names each Safe it didn't reach.
    #[tokio::test(start_paused = true)]
    async fn eight_safes_with_a_slow_feed_answer_within_the_limit() {
        let (answers, took) = eight(8).await;
        assert!(answers.iter().all(|a| a["error"].is_null()), "{answers:?}");
        assert_eq!(took.as_secs(), 16);

        let (answers, took) = eight(15).await;
        assert_eq!(took, EVERY_SAFE_WITHIN);
        for (i, answer) in answers.iter().enumerate() {
            assert_eq!(answer["safe"], format!("safe-{}", i + 1));
            assert_eq!(answer["error"] == "not_read", i >= 4, "{answer}");
        }
    }
}
