//! rmcp tool registration.
//!
//! The `Service` is cheaply cloned per request; mutable state lives behind `Arc<Mutex<...>>`.

use crate::chain::ProvidersExt as _;
#[cfg(all(test, feature = "write"))]
mod approve_review_fork_tests;
mod bridge_refresh;
/// The one-tool server that comes up when config cannot be loaded. Present in both build variants.
pub mod diagnostic;
pub(crate) mod gas_wallets;
#[cfg(test)]
mod gas_wallets_tests;
#[cfg(feature = "write")]
pub(crate) mod guardian_location;
#[cfg(all(test, feature = "write"))]
mod guardian_location_tests;
pub(crate) mod health_short;
#[cfg(test)]
mod health_short_tests;
#[cfg(feature = "write")]
pub(crate) mod hl_owner_steps;
#[cfg(feature = "write")]
mod owner_chat_steps;
/// Paired browsers: list, end, sweep the expired (DIA-5421 part 6).
#[cfg(feature = "write")]
pub(crate) mod portal_lifecycle;
/// The remote portal's one-time pairing link (DIA-5421).
#[cfg(feature = "write")]
mod portal_link;
#[cfg(feature = "write")]
mod portal_pause;
/// The signature return: relay setup per curator key, and wake-time collect.
#[cfg(feature = "write")]
mod relay_wake;
/// The hourly check a routine calls (DIA-5424 part 7).
#[cfg(feature = "write")]
pub(crate) mod routine_check;
/// DIA-3418: the owner page's signed steps (the same verifier as chat's class-A steps).
#[cfg(feature = "write")]
pub(crate) use owner_chat_steps::page as owner_page_steps;
#[cfg(all(test, feature = "write"))]
pub(crate) mod owner_chat_steps_tests;
pub mod promote;

#[cfg(test)]
mod access_code_gate_tests;
mod activation_tools;
#[cfg(test)]
mod add_chain_context_tests;
pub mod annotations;
pub mod arg_schema;
#[cfg(feature = "write")]
pub(crate) mod base_gas_top_up;
mod billing_feed_access;
#[cfg(all(test, feature = "write"))]
pub(crate) use billing_feed_access::tests as billing_feed_access_tests;
mod bridge_claims;
#[cfg(feature = "write")]
pub(crate) mod bridge_eligibility;
#[cfg(feature = "write")]
pub(crate) mod by_hand_tools;
#[cfg(feature = "write")]
pub(crate) mod call_deadline;
#[cfg(feature = "write")]
mod checkout_package_change;
#[cfg(feature = "write")]
mod checkout_proposal;
#[cfg(feature = "write")]
mod checkout_tools;
#[cfg(feature = "write")]
pub(crate) mod chosen_networks;
mod compact_result;
pub(crate) mod compose_tools;
pub(crate) mod config_watch;
#[cfg(test)]
mod config_watch_tests;
#[cfg(test)]
mod conngate_tests;
mod cooldown_tools;
mod core_history;
#[cfg(feature = "write")]
mod core_hype_tools;
#[cfg(feature = "write")]
pub(crate) mod credential_tools;
mod erc20_tools;
mod feature_scope;
#[cfg(feature = "write")]
pub(crate) mod finalize_setup;
#[cfg(feature = "write")]
mod first_action_tools;
#[cfg(feature = "write")]
pub(crate) mod fresh_simulation;
#[cfg(test)]
mod funded_reading_tests;
#[cfg(feature = "write")]
pub(crate) mod funding_plan_tools;
mod gas_health;
mod paged_answer;
/// The protection status read names a stopped watchdog by this sentence.
#[cfg(feature = "write")]
pub(crate) use gas_health::{PROTECTION_NOT_CHECKED, WATCHDOG_STOPPED, stuck_words};
#[cfg(feature = "write")]
pub(crate) mod gas_route_tools;
mod gas_tools;
mod gather;
pub(crate) mod guide_tools;
#[cfg(feature = "write")]
mod hl_account_tools;
#[cfg(feature = "write")]
mod hl_pause;
#[cfg(feature = "write")]
mod hyperliquid_signer_tools;
pub(crate) mod identity_compat;
pub(crate) mod inputs;
#[cfg(feature = "write")]
mod limits_cover_first;
pub mod makinax_surface;
#[cfg(feature = "write")]
mod mandate_wait;
mod migrate_tools;
#[cfg(all(test, feature = "write"))]
mod no_review_mandate_tests;
mod onboard_tools;
pub(crate) mod operator_funding;
#[cfg(feature = "write")]
mod owner_change;
#[cfg(feature = "write")]
mod owner_console_reads;
#[cfg(feature = "write")]
mod owner_recipients;
#[cfg(feature = "write")]
mod owner_rules;
mod owner_tools;
#[cfg(feature = "write")]
mod package_selection_tools;
mod package_sync;
mod package_tools;
mod parse_refusal;
#[cfg(test)]
mod past_activity_catch_up_tests;
#[cfg(test)]
mod past_activity_stuck_tests;
mod perp_market_data;
#[cfg(feature = "write")]
pub(crate) mod perp_order;
#[cfg(feature = "write")]
pub(crate) mod perp_stops;
pub(crate) mod perp_tools;
#[cfg(feature = "write")]
pub(crate) mod plan_fee_wait;
#[cfg(feature = "write")]
mod plan_move_tools;
#[cfg(feature = "write")]
mod plan_relay_word;
#[cfg(feature = "write")]
pub(crate) mod proposal_journal;
#[cfg(feature = "write")]
mod protection_tools;
#[cfg(feature = "write")]
mod protective_orders;
#[cfg(feature = "write")]
mod restart_tools;
#[cfg(feature = "write")]
pub(crate) use protective_orders::{registry_read as protective_registry_read, resting_order_ids};
#[cfg(feature = "write")]
mod queue_route;
mod read_tools;
#[cfg(feature = "write")]
pub(crate) mod setup_approval_tools;
mod short_answer;
mod similar_actions;
pub(crate) mod tool_groups;
mod value_history;
mod vat_checkout_tools;
pub(crate) mod wait_next;
pub(crate) mod what_changed;
#[cfg(feature = "write")]
pub(crate) use read_tools::WITHDRAW_AMOUNT_UNIT;
#[cfg(all(test, feature = "write"))]
pub(crate) use read_tools::{CLASS_AMOUNT_UNIT, listed_amount_unit};
#[cfg(feature = "write")]
mod disconnect_wallet;
#[cfg(all(test, feature = "write"))]
mod renewal_notice_tests;
#[cfg(feature = "write")]
mod renewal_tools;
#[cfg(feature = "write")]
pub(crate) mod renewal_watch;
#[cfg(all(test, feature = "write"))]
mod renewal_watch_tests;
#[cfg(test)]
mod self_update_tests;
mod settings_review;
#[cfg(feature = "write")]
mod setup_funding;
#[cfg(feature = "write")]
mod setup_progress;
mod setup_tools;
#[cfg(feature = "write")]
pub(crate) mod subscription_checkout_tools;
mod tool_list_announce;
#[cfg(feature = "write")]
mod unsaved_batch;
#[cfg(feature = "write")]
mod unused_wallet_tools;
#[cfg(feature = "write")]
pub(crate) mod write_tools;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[cfg(feature = "write")]
use alloy::network::EthereumWallet;
use alloy::primitives::Address;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Content, Implementation, ServerCapabilities, ServerInfo},
    schemars, tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "write")]
use crate::{
    chain::signer::{SignerInfo, build_wallet, describe as describe_signer},
    pipeline::PipelineCtx,
    policy::{MandateRegistry, StaticSeverity},
    safety::audit_log::AuditLog,
    simulation::TenderlyClient,
    writes::ForkManager,
};
use crate::{
    chain::{Providers, module::IMakinaXModule},
    indexer::IndexerStore,
    instructions::{InstructionLibrary, builder},
    settings::Settings,
};

#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
    // Read by `offered_tool_names` to report the advertised tool surface.
    tool_router: ToolRouter<Self>,
}

/// The three facts about the signer that must move together.
#[cfg(feature = "write")]
#[derive(Clone)]
struct SignerState {
    info: SignerInfo,
    wallet: Option<EthereumWallet>,
    operator_address: Option<Address>,
}

/// The relay setup for one curator key fingerprint (`None`: paste only).
#[cfg(feature = "write")]
type RelaySlot = (
    Option<String>,
    Option<Arc<crate::relay::returns::Setup<crate::relay::transport::RelayHttp>>>,
);

struct Inner {
    // Hot-swappable state. Consumers snapshot-clone at function entry; guards are never held across `.await`.
    // The poller and owner endpoint share these handles.
    settings: Arc<std::sync::RwLock<Settings>>,
    providers: Arc<std::sync::RwLock<Providers>>,
    libraries: Arc<std::sync::RwLock<Arc<BTreeMap<String, InstructionLibrary>>>>,
    indexer: Arc<Mutex<IndexerStore>>,
    /// Background quick-setup runs of this process, one per chain.
    #[cfg(feature = "write")]
    quick_setup_jobs: crate::onboard::quick_setup_job::Jobs,
    poll_status: crate::portfolio::poller::PollStatusMap,
    /// Curator data-feed cache keyed (machine, package_id). Read-class: it moves no funds.
    feed: crate::feed::FeedCache,
    /// Installed-package registry: the local record of which packages each machine runs.
    packages: crate::packages::registry::PackageRegistry,
    /// Curator feed credentials, stored beside the curator rather than inside a package record.
    /// Read through `CredentialStore::resolve_for`, the single resolver every feed path uses.
    credentials: crate::credentials::CredentialStore,
    /// The last refused access-key request per Safe, in this process: the answer the
    /// agent was given, so a later read says the same stop instead of "ask again".
    /// Forgotten when the key is held or a later request is not refused.
    #[cfg(feature = "write")]
    key_refusals: std::sync::Mutex<std::collections::HashMap<Address, serde_json::Value>>,
    /// The signature-return relay setup, built on first use and kept per
    /// curator key (by fingerprint); `None` inside means paste only.
    #[cfg(feature = "write")]
    relay: std::sync::Mutex<Option<RelaySlot>>,
    /// When the last wake-time relay collect started (unix seconds).
    #[cfg(feature = "write")]
    relay_wake_at: std::sync::atomic::AtomicU64,
    /// Provenance: machine -> position -> governing packages. Shared with the pipeline's
    /// severity/staleness sources; rebuilt on refresh and on package install/remove.
    provenance: crate::feed::SharedProvenance,
    /// Live feed pollers keyed (machine, package_id) so install/remove can
    /// start/stop exactly one package's poller.
    feed_pollers: Mutex<std::collections::HashMap<(String, String), tokio::task::JoinHandle<()>>>,
    /// When each (machine, package_id) poller was last restarted after it ended, so a poller
    /// that dies on start is retried at most once per the package's `feed_s`.
    feed_poller_deaths: Mutex<std::collections::HashMap<(String, String), i64>>,
    /// When the write path last fetched each feed inline, so it retries at most once per the
    /// package's `feed_s`. Cleared on (re)install and when the curator's payment settles.
    feed_inline_attempts: Mutex<std::collections::HashMap<(String, String), i64>>,
    /// `notifications/tools/list_changed` is sent once.
    tool_list_announcement: tool_list_announce::ToolListAnnouncement,
    context: Mutex<DynamicContext>,
    /// The signer, swapped as one cell so `health_check` never reports a new operator address
    /// beside an old signer note.
    #[cfg(feature = "write")]
    signer: Arc<std::sync::RwLock<SignerState>>,
    /// The wallet the settings name couldn't be built, so the next reload tries again.
    #[cfg(feature = "write")]
    signer_not_built: std::sync::atomic::AtomicBool,
    #[cfg(feature = "write")]
    tenderly: Option<TenderlyClient>,
    /// Everything the write pipeline needs (build, simulate, policy, execute/enqueue). Also handed
    /// to the owner endpoint. Behind a lock so `refresh_state` can swap settings/libraries/providers
    /// while preserving the stateful parts (warm forks, receipts, quotes, ledger).
    #[cfg(feature = "write")]
    pipeline: Arc<std::sync::RwLock<PipelineCtx>>,
    /// Show-time presentation store that the paste wires verify against. Write-gated with the signing surface.
    #[cfg(feature = "write")]
    presentations: crate::onboard::headless::PresentationStore,
    /// The completion screen's first-swap probe cache. Write-gated with the adapters it asks;
    /// the read-only build's answer is `None`.
    #[cfg(feature = "write")]
    first_swap_probe: crate::onboard::first_swap::ProbeCache,
    /// Safes that booted without a usable instruction whitelist, keyed by safe name, with the real
    /// reason (not configured, or the actual load error).
    unrooted: Arc<std::sync::RwLock<BTreeMap<String, String>>>,
    /// The makinaX server the allowlisted makinaX tools run on ([`makinax_surface`]). Swapped whole by
    /// `refresh_state`; a call clones the `Arc` out and never holds the guard.
    makinax: std::sync::RwLock<Arc<makinax_mcp_server::MakinaxService>>,
    /// Why the owner endpoint is not serving, if it failed to bind. Surfaced as a `blocking`
    /// entry by `health_check`.
    owner_endpoint_failure: Arc<std::sync::RwLock<Option<String>>>,
    /// Set when this process lost the single-instance race and runs `Role::Observing`:
    /// (holder pid, disabled-capability note).
    observing: Arc<std::sync::RwLock<Option<(u32, String)>>>,
    /// The single-instance role this process holds, when it holds one.
    ///
    /// `None` means no role at all (a one-shot `orbit-mcp <tool>` invocation), which must never
    /// promote: only a long-lived process that acquired a role at startup can.
    lock_role: Arc<std::sync::RwLock<Option<crate::single_instance::Role>>>,
    /// When this process took the acting role (unix s), so `health_check` can tell an earlier
    /// run's heartbeat from one this process has not written yet.
    acting_since: std::sync::RwLock<Option<i64>>,
    /// `verify_setup`'s last verdict per machine, carried by the onboarding status.
    /// Absent means `verify_setup` has not run. See [`crate::setup::Verdict`].
    setup_verdicts: Arc<std::sync::Mutex<std::collections::HashMap<String, crate::setup::Verdict>>>,
    /// What the config watcher and the last reload know about config.toml on disk ([`config_watch`]).
    config_watch: std::sync::Mutex<config_watch::WatchState>,
    /// Held by an in-process config writer from its write of config.toml through its own
    /// `apply_refresh`, so the watcher never reloads a write mid-way. Lock order:
    /// `setup_scope::MUTATION`, then `send_lock`, then this, then `reload`.
    config_write: tokio::sync::Mutex<()>,
    /// One `apply_refresh` at a time, across the whole settings, providers and pipeline swap.
    /// Always the last lock taken.
    reload: tokio::sync::Mutex<()>,
    /// The restart-only settings this process started with, so `health_check` can say when the file asks for different ones.
    boot_restart_only: serde_json::Value,
    /// Networks whose file connection list was not used at the last load (start or reload)
    /// because it is not the approved one.
    connections_not_used: std::sync::RwLock<crate::connections_approved::Outcome>,
}

#[derive(Debug, Clone)]
struct DynamicContext {
    default_machine: Option<String>,
}

/// What one package audit concluded, in the shape its callers roll up.
struct AuditRollup {
    report: serde_json::Value,
    hard: usize,
    warn: usize,
    /// Declared positions the feed is not serving right now. Informational as an install gate,
    /// decisive for liveness: a package cannot increase a position the feed does not cover.
    uncovered: usize,
    /// Declared positions on chain sections that declare a `full` feed; the denominator `uncovered`
    /// is measured against. Zero for content-only packages.
    feed_declared: usize,
}

impl AuditRollup {
    /// Is the curator's feed currently serving every declared position? Content-only packages
    /// (no feed) are trivially serving.
    fn serving(&self) -> bool {
        self.uncovered == 0
    }

    /// The liveness answer `package_health` publishes. Any uncovered position degrades it,
    /// but nothing here blocks an install or an exit.
    fn healthy(&self) -> bool {
        self.hard == 0 && self.warnings() == 0 && self.serving()
    }

    /// The report's advisory notes (a served position missing an optional field); they never flip `healthy`.
    fn advisories(&self) -> Vec<serde_json::Value> {
        self.report["layers"]
            .as_object()
            .into_iter()
            .flat_map(|layers| layers.values())
            .flat_map(|layer| layer["issues"].as_array().into_iter().flatten())
            .filter(|issue| {
                issue["code"]
                    .as_str()
                    .is_some_and(|c| ADVISORY_CODES.contains(&c))
            })
            .cloned()
            .collect()
    }

    /// Warnings that count against health: every warning but the advisories.
    fn warnings(&self) -> usize {
        let advisory_warns = self
            .advisories()
            .iter()
            .filter(|i| i["severity"] == "warn")
            .count();
        self.warn.saturating_sub(advisory_warns)
    }

    fn health_summary(&self) -> serde_json::Value {
        let serving = if self.feed_declared == 0 {
            "not_required"
        } else if self.uncovered == 0 {
            "serving"
        } else if self.uncovered >= self.feed_declared {
            "unavailable"
        } else {
            "partial"
        };
        let warn = self.warnings();
        let advisories = self.advisories();
        // `partially_verified` also means an info-severity check failed (any info code not in
        // INFORMATIONAL_INFO_CODES); only a partial verdict with no failed check is "not a failure".
        let info_failed = self.report["layers"]
            .as_object()
            .into_iter()
            .flat_map(|layers| layers.values())
            .flat_map(|layer| layer["issues"].as_array().into_iter().flatten())
            .filter(|issue| {
                issue["severity"] == "info"
                    && !issue["code"].as_str().is_some_and(|c| {
                        crate::packages::audit::INFORMATIONAL_INFO_CODES.contains(&c)
                    })
            })
            .count();
        let audit = if self.hard > 0 {
            "hard_issues"
        } else if warn > 0 {
            "warnings"
        } else if self.report["verdict"] == "partially_verified" {
            "partially_verified"
        } else {
            "clear"
        };
        let reasons: std::collections::BTreeSet<_> = self.report["layers"]
            .as_object()
            .into_iter()
            .flat_map(|layers| layers.values())
            .flat_map(|layer| layer["issues"].as_array().into_iter().flatten())
            .filter(|issue| {
                issue["severity"] == "hard"
                    || issue["severity"] == "warn"
                    || issue["code"] == "coverage_missing"
            })
            .filter_map(|issue| issue["code"].as_str())
            .filter(|code| !ADVISORY_CODES.contains(code))
            .collect();
        let advisory_notes: Vec<&str> = advisories
            .iter()
            .filter_map(|i| i["message"].as_str().or_else(|| i["detail"].as_str()))
            .collect();
        serde_json::json!({"feed_state":serving,"audit_state":audit,"reason_codes":reasons,
            "advisories": advisory_notes,
            "summary":format!("Feed: {serving}. Audit: {audit} ({} hard issues, {} warnings{}).",self.hard,warn,
                if advisories.is_empty() { String::new() } else { format!("; {} optional notes, which don't affect health", advisories.len()) }),
            "next": if !self.serving() { "Review feed coverage and authentication in l3_feed. Restore the missing serving data and recheck; exits retain their existing policy checks." } else if self.hard>0||warn>0 { "Serving does not mean the audit is clear. Review the named layer issues; no payment or permission change is implied." } else if audit=="partially_verified" && info_failed > 0 { "A check found a problem; see the issues per layer. It keeps the audit from being clean." } else if audit=="partially_verified" { "Some checks could not be completed; they are listed as `unverified` per layer. A check that could not complete is not a failure." } else if self.feed_declared == 0 { "Package check passed. Nothing to act on." } else { "Feed serving and package check passed. Nothing to act on." }})
    }
}

/// Issue codes that are notes, not faults: a position served without an optional field.
/// Kept in the report and listed as `advisories`.
const ADVISORY_CODES: &[&str] = &["advisory_field_omitted"];

/// Loose semver comparison for update surfacing: `a` strictly newer than `b`. A release is newer
/// than its own pre-releases. A version with no number falls back to string comparison. Only used
/// to tell the user a version exists.
fn version_newer(a: &str, b: &str) -> bool {
    let numbers =
        |v: &str| -> Vec<u64> { v.split('.').filter_map(|s| s.parse::<u64>().ok()).collect() };
    let parse = |v: &str| {
        let v = v.split('+').next().unwrap_or(v);
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (v, None),
        };
        (numbers(core), pre.is_none(), numbers(pre.unwrap_or("")))
    };
    let (pa, pb) = (parse(a), parse(b));
    if pa.0.is_empty() || pb.0.is_empty() {
        return a > b;
    }
    pa > pb
}

/// Whether the catalog's manifest is an update for an installed package: a newer
/// version that changes more than the wording fields. A version whose only change
/// is its name, description or owner summary is not offered. When the two can't be
/// compared, the update is reported.
fn update_available(
    catalog: &crate::packages::PackageManifest,
    installed: &crate::packages::registry::InstalledPackage,
) -> bool {
    version_newer(&catalog.version, &installed.version)
        && !same_apart_from_texts(catalog, &installed.manifest)
}

#[cfg(test)]
#[path = "package_texts_tests.rs"]
mod package_texts_tests;

fn same_apart_from_texts(
    a: &crate::packages::PackageManifest,
    b: &crate::packages::PackageManifest,
) -> bool {
    let strip = |m: &crate::packages::PackageManifest| {
        let mut v = serde_json::to_value(m).ok()?;
        let o = v.as_object_mut()?;
        o.remove("version");
        // Each version is signed anew, so the signature always differs.
        if let Some(ver) = o.get_mut("verification").and_then(|v| v.as_object_mut()) {
            ver.remove("manifest_sig");
        }
        let meta = o.get_mut("metadata")?.as_object_mut()?;
        for k in ["name", "description", "owner_summary"] {
            meta.remove(k);
        }
        Some(v)
    };
    match (strip(a), strip(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Functional requirements for a module migration: what the machine needs on the new module,
/// from rootfile + packages + config, independent of the export snapshot.
fn migration_requirements(
    cfg: &crate::settings::MachineConfig,
    lib: Option<&InstructionLibrary>,
    installed: &[crate::packages::registry::InstalledPackage],
    snap: &crate::migrate::ModuleSnapshot,
    signer_operator: Option<Address>,
    registry: &crate::bridges::selection::BridgeScope,
) -> crate::migrate::batch::FunctionalRequirements {
    let mut reqs = crate::migrate::batch::FunctionalRequirements::default();
    if snap.scalars.accounting_currency != Address::ZERO {
        reqs.tokens.insert(snap.scalars.accounting_currency);
    }
    // Only affected tokens require direct feeds; position tokens are valued through their accounting instruction.
    if let Some(lib) = lib {
        reqs.tokens
            .extend(crate::instructions::feed_required_tokens(lib.iter()));
    }
    reqs.tokens.remove(&Address::ZERO);
    if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
        for pkg in installed {
            if let Some(sect) = pkg.manifest.chain_section(chain_id) {
                for r in &sect.runtime_requirements {
                    if r.req_type == "feed_route"
                        && let Some(tok) = r.check.args.first()
                        && let Ok(token) = tok.parse::<Address>()
                    {
                        reqs.tokens.insert(token);
                    }
                }
            }
            for b in crate::bridges::selection::select(&pkg.manifest, registry)
                .bridges
                .iter()
                .filter(|b| b.from_chain == chain_id)
            {
                reqs.bridges
                    .insert(u16::try_from(b.bridge_id).unwrap_or(u16::MAX));
            }
        }
    }
    reqs.swapper_ids.extend(cfg.swappers.values().copied());
    reqs.swapper_ids
        .extend(snap.swappers.iter().map(|s| s.swapper_id));
    reqs.bridges
        .extend(cfg.bridge_intents.iter().map(|bi| bi.bridge_id));
    if let Some(op) = cfg.read_operator(signer_operator) {
        reqs.operators.insert(op);
    }
    if let Some(g) = cfg.guardian_address {
        reqs.guardians.insert(g);
    }
    reqs
}

/// Rebuild the K4 provenance map from config + rootfiles + the installed
/// registry. Called at startup, on refresh, and after install/remove.
pub(crate) fn build_provenance(
    settings: &Settings,
    libraries: &BTreeMap<String, InstructionLibrary>,
    packages: &crate::packages::registry::PackageRegistry,
) -> crate::packages::provenance::ProvenanceMap {
    let mut map = crate::packages::provenance::ProvenanceMap::new();
    for (name, m) in &settings.machines {
        let Some(chain_id) = crate::chain::chain_id_for(&m.chain) else {
            continue;
        };
        let position_ids = libraries
            .get(name)
            .map(|l| l.position_ids())
            .unwrap_or_default();
        let installed = packages.list(name).unwrap_or_default();
        let mut prov = crate::packages::provenance::build(chain_id, &position_ids, &installed);
        // The loaded root's own record.
        let loaded_root = libraries
            .get(name)
            .filter(|l| !l.is_placeholder() && !l.root().is_zero())
            .map(|l| format!("{:?}", l.root()));
        let stored = loaded_root.as_deref().and_then(|root| {
            crate::compose::load_caliber_for_root(&settings.state_dir(), name, root)
        });
        // A removed package governs its leaves until the live root drops them, judged against that
        // record.
        let record = stored
            .as_ref()
            .filter(|_| packages.retired(name).is_ok_and(|r| !r.is_empty()))
            .map(|sc| {
                crate::compose::RecordLeaves::new(
                    &sc.doc,
                    &crate::compose::offline_template_trees(settings, Some(&sc.integrations_ref)),
                )
            });
        crate::packages::retired::apply_stored(
            &mut prov,
            packages,
            name,
            chain_id,
            record.as_ref(),
        );
        // Orbit's own composed leaves (owner targets), from the loaded root's record: the only
        // record of which position id carries which owner-attested recipient.
        match &stored {
            Some(sc) => {
                prov.owner_leaves = crate::packages::provenance::owner_leaves_of(&sc.doc);
            }
            None => prov.owner_leaves_unknown = loaded_root.is_some(),
        }
        map.insert(name.clone(), prov);
    }
    map
}

/// Whether any configured Safe has package records, installed or removed. Unreadable records
/// count: provenance then holds every restriction, and only the curator source applies it.
#[cfg(feature = "write")]
fn curator_records_present(
    settings: &Settings,
    packages: &crate::packages::registry::PackageRegistry,
) -> bool {
    settings.machines.keys().any(|name| {
        packages.list(name).map_or(true, |l| !l.is_empty())
            || packages.retired(name).map_or(true, |r| !r.is_empty())
    })
}

/// Spawn the split-cadence poller for one installed feed-bearing package.
/// Returns `None` when the package serves no feed on this chain.
fn feed_client_for(
    chain_id: u64,
    pkg: &crate::packages::registry::InstalledPackage,
    creds: &crate::credentials::CredentialStore,
    safe: alloy::primitives::Address,
) -> Option<crate::feed::FeedClient> {
    let fb = pkg.manifest.chain_section(chain_id)?.feed.as_ref()?;
    let mut client = crate::feed::FeedClient::for_package(
        &fb.endpoint,
        fb.signer_pubkey,
        chain_id,
        &pkg.package_id,
        // The Safe decides which credential. The scope is dropped here on purpose: the poller only
        // authenticates, and a legacy unscoped key is the right fallback when this Safe has none.
        // The key goes only to the origin it was accepted at (or, with no recorded acceptance, to
        // the feed this signed manifest declares).
        creds
            .resolve_for(pkg, safe)
            .and_then(|r| r.scoped(Some(&fb.endpoint))),
    );
    // Said only when a held key is kept from this feed and it answers 401.
    client.key_withheld_notice = Some(crate::key_scope::key_not_for_this_feed(
        &pkg.manifest.curator.id,
        Some(&format!("{safe:?}")),
    ));
    // The curator key that signed this installed manifest is the only key that may rotate the feed's signer.
    client.anchor = Some(crate::feed::keys::Anchor::new(
        &pkg.manifest.curator.id,
        pkg.manifest.curator.pubkey,
    ));
    Some(client)
}

/// Fill the in-memory feed cache inline for a machine's governing feeds when it has no
/// verified data yet, or its data is older than the package's `feed_s`. Does the same
/// fetch and verification as the poller; a floor for non-daemon contexts (the one-shot CLI,
/// a just-started server), not a replacement for polling. Used by market-data reads too, so
/// it is in both builds.
async fn ensure_feeds_fresh_impl(
    machine: &str,
    chain_id: u64,
    installed: &[crate::packages::registry::InstalledPackage],
    feed: &crate::feed::FeedCache,
    creds: &crate::credentials::CredentialStore,
    safe: alloy::primitives::Address,
    refresh: bool,
    attempts: &Mutex<std::collections::HashMap<(String, String), i64>>,
) -> std::collections::BTreeSet<String> {
    let mut fetched = std::collections::BTreeSet::new();
    for pkg in installed {
        // Only packages that serve a feed on this chain, and only with no verified payload yet or
        // data older than the package's cadence; at most one inline attempt per `feed_s`.
        let now = chrono::Utc::now().timestamp();
        let key = (machine.to_string(), pkg.package_id.clone());
        let last_attempt = attempts.lock().unwrap().get(&key).copied();
        let needs = inline_refetch_due(
            feed.get(machine, &pkg.package_id)
                .and_then(|f| f.last_success_unix),
            last_attempt,
            now,
            feed_period_s(pkg, chain_id),
        );
        if !needs && !refresh {
            continue;
        }
        let Some(client) = feed_client_for(chain_id, pkg, creds, safe) else {
            continue;
        };
        attempts.lock().unwrap().insert(key, now);
        // Best-effort: a fetch failure leaves the cache as-is, and the fail-closed no-verified-data
        // path then fires with an honest reason.
        let _ = client.poll_feed(machine, feed).await;
        fetched.insert(pkg.package_id.clone());
    }
    fetched
}

fn spawn_package_poller(
    machine: &str,
    chain_id: u64,
    pkg: &crate::packages::registry::InstalledPackage,
    feed: &crate::feed::FeedCache,
    creds: &crate::credentials::CredentialStore,
    safe: alloy::primitives::Address,
) -> Option<((String, String), tokio::task::JoinHandle<()>)> {
    let section = pkg.manifest.chain_section(chain_id)?;
    let fb = section.feed.as_ref()?;
    let client = feed_client_for(chain_id, pkg, creds, safe)?;
    let poll = fb.poll.clone().unwrap_or_default();
    // A poller whose key was refused re-reads the key on file.
    let rebuild: crate::feed::ClientRebuild = {
        let (pkg, creds) = (pkg.clone(), creds.clone());
        Box::new(move || feed_client_for(chain_id, &pkg, &creds, safe))
    };
    let handle = crate::feed::spawn_poller(
        machine.to_string(),
        client,
        feed.clone(),
        poll.severity_s.unwrap_or(DEFAULT_SEVERITY_S),
        feed_period_s(pkg, chain_id),
        Some(rebuild),
    );
    Some(((machine.to_string(), pkg.package_id.clone()), handle))
}

/// Default cadence for a manifest that omits `poll.feed_s`.
const DEFAULT_FEED_S: u64 = 300;

/// Default status-poll cadence for a manifest that omits `poll.severity_s`; also the retry hint while access is activating.
pub(crate) const DEFAULT_SEVERITY_S: u64 = 60;

/// The package's own feed cadence, the value its poller runs at. Used for spawning, restart back-off and the write-path floor.
fn feed_period_s(pkg: &crate::packages::registry::InstalledPackage, chain_id: u64) -> u64 {
    pkg.manifest
        .chain_section(chain_id)
        .and_then(|s| s.feed.as_ref())
        .and_then(|f| f.poll.as_ref())
        .and_then(|p| p.feed_s)
        .unwrap_or(DEFAULT_FEED_S)
}

/// Refetch when never fetched, or older than the package's own cadence.
fn feed_needs_refetch(last_success_unix: Option<i64>, now: i64, feed_s: u64) -> bool {
    match last_success_unix {
        None => true,
        Some(at) => now.saturating_sub(at) > feed_s as i64,
    }
}

/// An inline (write-path) refetch is due when the data is past the package's cadence and this
/// process has not itself tried within that cadence: at most one fetch per `feed_s`.
fn inline_refetch_due(
    last_success_unix: Option<i64>,
    last_attempt_unix: Option<i64>,
    now: i64,
    feed_s: u64,
) -> bool {
    feed_needs_refetch(last_success_unix, now, feed_s)
        && feed_needs_refetch(last_attempt_unix, now, feed_s)
}

/// A fetch time later than now cannot be a real age (the clock moved back); it is never fresh.
fn fetched_in_the_future(success_unix: Option<i64>, now: i64) -> bool {
    success_unix.is_some_and(|t| t > now)
}

/// One health row. "Stale" is judged against the curator's own SLA (`max_age_s`) and the mandate's
/// L2 tier. For a dead poller it is stale once older than `feed_s` and never `usable_here`; a running
/// poller is stale once the data is older than two cadences.
pub(crate) fn feed_health_row(
    safe: &str,
    package_id: &str,
    age_s: Option<u64>,
    poll: &crate::packages::FeedPoll,
    mandate_l2_after_s: Option<u64>,
    poller: &str,
) -> serde_json::Value {
    let over_sla = matches!((age_s, poll.max_age_s), (Some(a), Some(max)) if a > max);
    let over_l2 = matches!((age_s, mandate_l2_after_s), (Some(a), Some(l2)) if a > l2);
    let dead = poller == "dead";
    let cadence = poll.feed_s.unwrap_or(DEFAULT_FEED_S);
    let past_cadence = matches!(age_s, Some(a) if a > cadence);
    // A running poller keeps its data younger than one cadence (plus the seconds a poll takes);
    // data older than two cadences means a whole scheduled poll went by without refreshing it.
    // The age is the data's own, never the process's uptime.
    let missed_a_poll = matches!(age_s, Some(a) if a > cadence.saturating_mul(2));
    let status = match age_s {
        None if poller == "running" => "waiting_for_first_payload",
        None => "no_data_here",
        Some(_) if over_sla || over_l2 || (dead && past_cadence) || missed_a_poll => "stale",
        Some(_) => "fresh",
    };
    serde_json::json!({
        "safe": safe,
        "package_id": package_id,
        "age_s": age_s,
        "feed_s": poll.feed_s,
        "severity_s": poll.severity_s,
        "curator_max_age_s": poll.max_age_s,
        "mandate_l2_after_s": mandate_l2_after_s,
        "poller": poller,
        "status": status,
        "usable_here": status == "fresh" && !dead,
    })
}

/// Say why a poller ended. Its loop never returns, so an end is a panic or an abort.
fn log_poller_end(key: &(String, String), handle: tokio::task::JoinHandle<()>) {
    use futures::FutureExt as _;
    let why = match handle.now_or_never() {
        Some(Err(e)) if e.is_panic() => {
            let payload = e.into_panic();
            let msg = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            format!("panicked: {}", crate::redact::no_urls(&msg))
        }
        Some(Err(_)) => "was cancelled".to_string(),
        Some(Ok(())) => "returned".to_string(),
        None => "had not finished".to_string(),
    };
    tracing::warn!(safe = %key.0, package = %key.1, "feed poller {why}; restarting it");
}

impl Service {
    fn should_run_feed_pollers(&self) -> bool {
        match self.inner.lock_role.read().unwrap().as_ref() {
            // No role recorded (CLI / not yet decided): standing pollers wait for `record_role(Acting)`.
            None => false,
            Some(r) => r.is_acting(),
        }
    }

    fn stop_feed_pollers(&self) {
        let mut map = self.inner.feed_pollers.lock().unwrap();
        for (_, h) in map.drain() {
            h.abort();
        }
    }

    fn start_feed_pollers(&self) {
        let settings = self.settings();
        let mut map = self.inner.feed_pollers.lock().unwrap();
        for (name, m) in &settings.machines {
            let Some(chain_id) = crate::chain::chain_id_for(&m.chain) else {
                continue;
            };
            for pkg in self.inner.packages.list(name).unwrap_or_default() {
                let key = (name.clone(), pkg.package_id.clone());
                // Only a live poller is kept; a finished one is replaced.
                if map.get(&key).is_some_and(|h| !h.is_finished()) {
                    continue;
                }
                if let Some((key, handle)) = spawn_package_poller(
                    name,
                    chain_id,
                    &pkg,
                    &self.inner.feed,
                    &self.inner.credentials,
                    m.safe,
                ) && let Some(displaced) = map.insert(key, handle)
                {
                    displaced.abort();
                }
            }
        }
    }

    /// Forget a feed's inline-refetch back-off, so the next governed write refetches it at once.
    pub(crate) fn clear_feed_refetch_backoff(&self, machine: &str, package_id: &str) {
        self.inner
            .feed_inline_attempts
            .lock()
            .unwrap()
            .remove(&(machine.to_string(), package_id.to_string()));
        // A (re)install or a settled payment may restore access; a refusal after it starts over at the first wait.
        self.inner
            .feed
            .holds()
            .restart(machine, package_id, chrono::Utc::now().timestamp());
    }

    /// A payment that newly reads as collected (`awaiting_index`) or `active` clears the back-off
    /// of every feed that curator serves this Safe.
    /// A payment record Orbit made and saw settled (its own collection on record, and the
    /// curator's index covering it: what makes the plan read paid) clears a renewal notice
    /// about the same curator and plan that was raised before that payment. A state the
    /// curator only reports does not.
    #[cfg(feature = "write")]
    pub(crate) fn note_collected_payment(
        &self,
        machine: &str,
        p: &crate::onboard::paid_progress::Progress,
    ) {
        if let Some(paid_at) = p
            .paid_at
            .filter(|_| p.state == "active" && p.tx_hash.is_some())
        {
            renewal_watch::payment_recorded(
                &self.settings().state_dir(),
                machine,
                &p.curator,
                &p.tier,
                paid_at,
                chrono::Utc::now().timestamp(),
            );
        }
    }

    pub(crate) fn note_payment_transition(
        &self,
        machine: &str,
        before: &str,
        after: &str,
        curator: &str,
    ) {
        if before == after || !matches!(after, "awaiting_index" | "active") {
            return;
        }
        for pkg in self.inner.packages.list(machine).unwrap_or_default() {
            if pkg.manifest.curator.id == curator {
                self.clear_feed_refetch_backoff(machine, &pkg.package_id);
            }
        }
    }

    /// Is this process polling this feed? A finished task is not.
    pub(crate) fn poller_state(&self, machine: &str, package_id: &str) -> &'static str {
        match self
            .inner
            .feed_pollers
            .lock()
            .unwrap()
            .get(&(machine.to_string(), package_id.to_string()))
        {
            Some(h) if !h.is_finished() => "running",
            Some(_) => "dead",
            None => "not_this_process",
        }
    }

    /// Reap finished pollers, log why each ended, and restart each at most once per the package's
    /// `feed_s` after the last restart. Acting process only. Returns the keys left dead this time
    /// (they stay in the map, finished, so health reports them and the next call retries).
    ///
    /// Runs only from `health_check`; the write path refetches stale feeds inline (`ensure_feeds_fresh_impl`).
    pub(crate) fn supervise_feed_pollers(&self) -> Vec<(String, String)> {
        if !self.should_run_feed_pollers() {
            return Vec::new();
        }
        let now = chrono::Utc::now().timestamp();
        let settings = self.settings();
        // Disk reads before the map lock.
        let mut wanted = Vec::new();
        for (name, m) in &settings.machines {
            let Some(chain_id) = crate::chain::chain_id_for(&m.chain) else {
                continue;
            };
            for pkg in self.inner.packages.list(name).unwrap_or_default() {
                wanted.push((name.clone(), chain_id, m.safe, pkg));
            }
        }
        let mut map = self.inner.feed_pollers.lock().unwrap();
        let mut deaths = self.inner.feed_poller_deaths.lock().unwrap();
        let mut held_back = Vec::new();
        for (name, chain_id, safe, pkg) in wanted {
            let key = (name.clone(), pkg.package_id.clone());
            if !map.get(&key).is_some_and(|h| h.is_finished()) {
                continue; // live, or never started here (start_feed_pollers owns that)
            }
            let feed_s = feed_period_s(&pkg, chain_id) as i64;
            if deaths
                .get(&key)
                .is_some_and(|last| now.saturating_sub(*last) < feed_s)
            {
                held_back.push(key);
                continue;
            }
            deaths.insert(key.clone(), now);
            match spawn_package_poller(
                &name,
                chain_id,
                &pkg,
                &self.inner.feed,
                &self.inner.credentials,
                safe,
            ) {
                Some((k, h)) => {
                    if let Some(finished) = map.insert(k, h) {
                        log_poller_end(&key, finished);
                    }
                }
                // Nothing to start (the package serves no feed where this Safe now is). The finished entry stays,
                // so health reports it dead; the next try comes once the package's poll period has passed.
                None => {
                    tracing::warn!(
                        safe = %key.0,
                        package = %key.1,
                        "feed poller ended and could not be restarted; retrying at a health check once the package's poll period has passed"
                    );
                    held_back.push(key);
                }
            }
        }
        held_back
    }

    /// The installed feeds on every configured Safe with what the feed cache says about each; the
    /// one source of `health_check.feeds` and `instance.last_feed_poll_age_s`.
    /// (safe, package, poll config, last success, last answer)
    pub(crate) fn installed_feed_observations(
        &self,
    ) -> Vec<(
        String,
        String,
        crate::packages::FeedPoll,
        Option<i64>,
        Option<i64>,
    )> {
        let settings = self.settings();
        let mut out = Vec::new();
        for (name, m) in &settings.machines {
            let Some(chain_id) = crate::chain::chain_id_for(&m.chain) else {
                continue;
            };
            for pkg in self.inner.packages.list(name).unwrap_or_default() {
                let Some(feed) = pkg
                    .manifest
                    .chain_section(chain_id)
                    .and_then(|s| s.feed.as_ref())
                else {
                    continue;
                };
                let poll = feed.poll.clone().unwrap_or_default();
                let cached = self.inner.feed.get(name, &pkg.package_id);
                out.push((
                    name.clone(),
                    pkg.package_id.clone(),
                    poll,
                    cached.as_ref().and_then(|f| f.last_success_unix),
                    cached.as_ref().and_then(|f| f.last_contact_unix),
                ));
            }
        }
        out
    }

    /// One row per installed feed on every configured Safe, including how long ago the curator last
    /// answered at all (`last_answer_age_s`).
    pub(crate) fn feed_health(&self, now: i64) -> Vec<serde_json::Value> {
        #[cfg(feature = "write")]
        let l2 = self
            .pipeline()
            .mandates
            .active_global()
            .map(|g| g.global.staleness.l2_after_s);
        #[cfg(not(feature = "write"))]
        let l2: Option<u64> = None;
        let age = |t: Option<i64>| t.map(|t| now.saturating_sub(t).max(0) as u64);
        self.installed_feed_observations()
            .into_iter()
            .map(|(name, package_id, poll, success, contact)| {
                let poller = self.poller_state(&name, &package_id);
                let mut row = feed_health_row(&name, &package_id, age(success), &poll, l2, poller);
                if fetched_in_the_future(success, now) {
                    row["status"] = serde_json::json!("stale");
                    row["usable_here"] = serde_json::json!(false);
                    row["age_s"] = serde_json::Value::Null;
                }
                row["last_answer_age_s"] = serde_json::json!(age(contact));
                // A held feed says so, why, and when it asks again.
                if let Some(held) = self.inner.feed.holds().get(&name, &package_id) {
                    row["feed_requests"] = held.health(now);
                }
                // The record of curator key changes is unreadable, so this feed's data is not trusted until it is repaired.
                if let Some(damaged) = self.inner.feed.keys().damaged() {
                    row["feed_keys"] = damaged;
                }
                row
            })
            .collect()
    }
}

/// Formats a provider-rebuild failure for the agent-visible `error` field without echoing
/// any RPC endpoint, whatever the upstream error's `Display` contains.
fn provider_rebuild_failed(e: &impl std::fmt::Display) -> String {
    format!(
        "provider rebuild failed: {}",
        crate::redact::no_urls(&e.to_string())
    )
}

#[cfg(test)]
mod provider_rebuild_failed_tests {
    use super::provider_rebuild_failed;

    /// A fake error standing in for an upstream variant whose `Display` carries the raw RPC url.
    #[test]
    fn a_keyed_url_inside_the_underlying_error_is_redacted() {
        struct FakeProviderError(&'static str);
        impl std::fmt::Display for FakeProviderError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.0)
            }
        }
        let e = FakeProviderError(
            "invalid rpc_urls.mainnet: https://mainnet.example.invalid/v2/SECRETKEY123",
        );
        let msg = provider_rebuild_failed(&e);
        assert!(msg.starts_with("provider rebuild failed: "), "{msg}");
        assert!(!msg.contains("SECRETKEY123"), "key leaked: {msg}");
        assert!(!msg.contains("example.invalid"), "host leaked: {msg}");
        assert!(!msg.contains("://"), "a URL reached the agent: {msg}");
    }
}

/// The refusal for a `safe` argument that names no configured wallet. A network's key (#251) is
/// still refused, never resolved to a wallet: the refusal names the wallets on that network, by
/// the names list_safes shows, and no addresses.
pub(crate) fn unknown_wallet_refusal<'a>(
    name: &str,
    wallets: impl Iterator<Item = (&'a str, &'a str)>,
) -> McpError {
    let wallets: Vec<(&str, &str)> = wallets.collect();
    let choices: Vec<_> = wallets
        .iter()
        .map(|(safe, chain)| serde_json::json!({"safe": safe, "chain": chain}))
        .collect();
    let on_network: Vec<&str> = wallets
        .iter()
        .filter(|(_, chain)| *chain == name)
        .map(|(safe, _)| *safe)
        .collect();
    let is_network = !on_network.is_empty() || crate::chain::chain_id_for(name).is_some();
    let mut message = format!("unknown machine `{name}`.");
    let mut data = serde_json::json!({"configured_safes": choices, "scope_resolution": "explicit_safe_name_required"});
    if is_network {
        if on_network.is_empty() {
            message.push_str(&format!(
                " `{name}` names a network, and no wallet is set up on it."
            ));
        } else {
            message.push_str(&format!(
                " `{name}` names a network. Your wallets on it: {}.",
                on_network.join(", ")
            ));
        }
        data["wallets_on_network"] = serde_json::json!(on_network);
    } else {
        message.push_str(" Pass a configured Safe name from the choices below.");
    }
    McpError::invalid_params(message, Some(data))
}

impl Service {
    /// What the module currently holds for each bridgeId the owner is overriding.
    ///
    /// `None` means the read failed, distinct from a value. Reads only the overridden ids.
    async fn current_bridge_caps(
        providers: &Providers,
        cfg: &crate::settings::MachineConfig,
        ids: impl IntoIterator<Item = u16>,
    ) -> std::collections::BTreeMap<u16, Option<u32>> {
        let mut out = std::collections::BTreeMap::new();
        let provider = providers.get(&cfg.chain).ok();
        for id in ids {
            let value = match &provider {
                None => None,
                Some(p) => crate::chain::module::IMakinaXModule::new(cfg.module, p)
                    .getMaxBridgeLossBps(id)
                    .call()
                    .await
                    .ok()
                    .and_then(|v| u32::try_from(v).ok()),
            };
            out.insert(id, value);
        }
        out
    }

    /// The owner page's endpoint state, from the poller's last health read of the Safes on `chain`.
    #[cfg(feature = "write")]
    pub(crate) fn chain_reachability(&self, settings: &Settings, chain: &str) -> Option<bool> {
        // A copy: judging reads setup records, and the poller waits for this lock.
        let statuses = self.inner.poll_status.lock().unwrap().clone();
        crate::portfolio::poller::chain_reachability(settings, &statuses, chain)
    }

    pub async fn new(settings: Settings) -> crate::Result<Self> {
        Self::new_with_daemons(settings).await
    }

    /// A Service for a one-shot CLI invocation.
    ///
    /// It records no role, so it keeps no standing pollers. `cli::try_run` gates the signing tools
    /// behind the same `single_instance` lock the server takes; read/simulate tools stay lock-free
    /// beside a live server.
    pub async fn new_cli(settings: Settings) -> crate::Result<Self> {
        Self::new_with_daemons(settings).await
    }

    async fn new_with_daemons(mut settings: Settings) -> crate::Result<Self> {
        // Layer 1 of the scrub knows this config's endpoints however the settings were made.
        crate::redact::register_settings(&settings);
        // A network with a Safe starts on its approved connection list, whatever the file says now;
        // the first start records the current lists as approved. Only for settings read from a file.
        let connections_not_used = if settings.loaded_digest.is_some() {
            crate::connections_approved::enforce(&mut settings, None)
        } else {
            Default::default()
        };
        if connections_not_used != Default::default() {
            tracing::warn!(
                chains = ?connections_not_used.not_used,
                "connection settings changed outside the approved route were not used"
            );
        }
        settings
            .commit_module_sources()
            .map_err(crate::Error::Config)?;
        let boot_restart_only = config_watch::restart_only_view(&settings);
        let providers = Providers::from_settings(&settings).await?;

        // Rootfile loading is tolerant per safe: a safe without a usable root boots unrooted, since
        // `compose_root`, which produces rootfiles, only exists inside a running server.
        // A rootfile_pin mismatch stays fatal: the wrong rootfile is linked.
        let mut libraries = BTreeMap::new();
        let mut unrooted: BTreeMap<String, String> = BTreeMap::new();
        for (name, m) in &settings.machines {
            let Some(src) = &m.rootfile else {
                unrooted.insert(
                    name.clone(),
                    "no `rootfile` configured for this safe".to_string(),
                );
                // An empty library, not an absent one, so every lookup (including `compose_root`) still works.
                libraries.insert(name.clone(), InstructionLibrary::empty("none (unrooted)"));
                continue;
            };
            let lib = match InstructionLibrary::load(src).await {
                Ok(lib) => lib,
                // The real error, never a guessed cause: "file not found" and "malformed TOML" need different remedies.
                Err(e) => {
                    tracing::warn!(
                        machine = %name, rootfile = %src, error = %e,
                        "rootfile could not be loaded — this safe boots UNROOTED (inspect, install packages and compose; execution is unavailable until a root is signed)"
                    );
                    unrooted.insert(name.clone(), format!("rootfile {src}: {e}"));
                    libraries.insert(name.clone(), InstructionLibrary::empty("none (unrooted)"));
                    continue;
                }
            };
            if let Some(pin) = &m.rootfile_pin {
                let computed = format!("{:?}", lib.root());
                if !pin.eq_ignore_ascii_case(&computed) {
                    return Err(crate::error::Error::Config(format!(
                        "machine `{}`: rootfile {} computes root {} but rootfile_pin says {} — \
                         wrong rootfile linked (or stale pin after a root update)",
                        name, src, computed, pin
                    )));
                }
            }
            libraries.insert(name.clone(), lib);
        }
        if !unrooted.is_empty() {
            tracing::info!(
                safes = ?unrooted.keys().collect::<Vec<_>>(),
                "booting with unrooted safes — install packages, compose_root, then have the owner sign setAllowedInstrRoot"
            );
        }
        // "At least one safe can act", counting real libraries rather than map entries (unrooted
        // safes carry an empty placeholder library). A server where nothing has leaves is a bootstrap server.
        let has_any_root = libraries.values().any(|l| !l.is_placeholder());
        // After the product's own load and pin check, so a pin mismatch fails boot before the
        // makinaX tools load the same rootfiles.
        let makinax = makinax_surface::build(&settings).await;

        let libraries = Arc::new(libraries);
        let indexer = Arc::new(Mutex::new(IndexerStore::open(
            &settings.mcp.position_index_db,
        )?));
        // Before anything reads it: a name can stand for another wallet since the last start.
        indexer.lock().unwrap().settle_wallet_histories(&settings);
        // Record once that a Safe was set up here, so removing it from the file later doesn't turn
        // the owner page's signatures off.
        #[cfg(feature = "write")]
        crate::owner::owner_signed::safe_was_set_up(&settings);
        // DIA-3422: approvals from chat left waiting by an earlier Orbit never run; each still open
        // becomes a request the owner confirms in Needs you.
        #[cfg(feature = "write")]
        crate::pipeline::agent_approval::retire_waiting_approvals(
            &settings.state_dir(),
            &indexer,
            chrono::Utc::now().timestamp(),
        );
        // The practice ledger opens on the first practice run, so a file that cannot be opened never
        // blocks boot. Refused here only when it would be the live index itself.
        #[cfg(feature = "write")]
        let rehearsal_db =
            crate::indexer::separate_rehearsal_db_path(&settings.mcp.position_index_db)?;
        // An existing one learns whose history it holds now, before a name can change wallets.
        #[cfg(feature = "write")]
        if rehearsal_db.exists()
            && let Ok(practice) = IndexerStore::open(&rehearsal_db)
        {
            practice.settle_wallet_histories(&settings);
        }
        #[cfg(feature = "write")]
        let rehearsal = crate::pipeline::RehearsalLedger::lazy(rehearsal_db);

        // Installed-package registry and provenance map.
        let packages = crate::packages::registry::PackageRegistry::new(settings.registry_dir());
        let credentials = crate::credentials::CredentialStore::new(settings.credentials_dir());
        let provenance: crate::feed::SharedProvenance = Arc::new(std::sync::RwLock::new(
            build_provenance(&settings, &libraries, &packages),
        ));

        // Curator data feeds: one split-cadence poller per legacy `[data_feed]` machine (the implicit
        // `__legacy__` package) and one per installed feed-bearing package. A machine with neither has
        // no entries and every feed-derived rule is inert for it. Feed holds persist beside the other
        // state, so a restart waits out the same window.
        let feed = crate::feed::FeedCache::with_holds(crate::feed::hold::FeedHolds::load(
            settings.state_dir().join(crate::feed::hold::FILE),
        ));
        // Accepted feed key rotations persist too, so a restart cannot forget that a key was retired.
        let feed = feed.with_keys(crate::feed::keys::FeedKeys::load(
            settings.state_dir().join(crate::feed::keys::FILE),
        ));
        // Standing pollers start in `record_role(Acting)`, never here.
        let feed_pollers: std::collections::HashMap<(String, String), tokio::task::JoinHandle<()>> =
            std::collections::HashMap::new();
        let feed_pollers = Mutex::new(feed_pollers);
        let poll_status: crate::portfolio::poller::PollStatusMap = Arc::default();
        let default = settings.default_machine().map(|s| s.to_string());

        #[cfg(feature = "write")]
        let inner = {
            let signer_info = describe_signer(&settings.signer);

            // Build the wallet once if a signer is configured. Failure is non-fatal for read-only
            // operation: wallet stays `None` and writes refuse.
            let (wallet, signer_not_built) = match build_wallet(
                &settings.signer,
                settings.mcp.dev_mode,
            )
            .await
            {
                Ok(w) => (w, false),
                Err(e) => {
                    tracing::warn!(error = %e, "signer construction failed; writes will be unavailable");
                    (None, true)
                }
            };
            let operator_address = wallet
                .as_ref()
                .and_then(|w| <EthereumWallet as alloy::network::NetworkWallet<alloy::network::Ethereum>>::default_signer_address(w).into());
            match operator_address {
                Some(op) => {
                    tracing::info!(operator = %op, signer = signer_info.kind, "signer ready")
                }
                None => tracing::info!("no signer configured; writes unavailable"),
            }

            let tenderly = match settings.tenderly.as_ref() {
                Some(cfg) => match TenderlyClient::new(cfg.clone()) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        tracing::warn!(error = %e, "tenderly client init failed; ephemeral simulation will be unavailable");
                        None
                    }
                },
                None => None,
            };

            let audit = Arc::new(AuditLog::open(&settings.mcp.audit_log)?);
            // Receipts live in the state directory, so a simulation run by one process can be spent by another.
            let receipts = Arc::new(crate::writes::sim_receipt_store(
                crate::writes::receipt_window::BLOCK_TTL_BACKSTOP,
                &settings.state_dir(),
            ));
            let forks = Arc::new(ForkManager::new());
            let mandates = Arc::new(MandateRegistry::new(&settings));
            // Boot establishes the active view, so a Safe signed before it existed and configured now is recorded as seen here too.
            mandates.record_landed_predicted(&settings);
            // The version floor is durable, but a host that activated and rolled back on an earlier build
            // has no record of it; only the proposal history knows. Reconcile before anything can number a
            // proposal. An intent the journal will roll back (its limits never written) is not history.
            match crate::owner::proposal_records::floor_bodies(
                &indexer.lock().unwrap(),
                crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY,
                mandates.global_mandate_path(),
            ) {
                Ok(bodies) => mandates.reconcile_global_floor(&bodies),
                Err(e) => tracing::warn!(
                    error = %e,
                    "could not read the activated G1 proposal history; the version floor is \
                     whatever was recorded on disk"
                ),
            }
            // Once any safe has installed a package, the curator feed is the staleness and severity source,
            // resolved per position through provenance (most conservative wins). Installed or removed
            // records both count. The file/env stubs remain for safes (and tests) with no package.
            let any_feed = curator_records_present(&settings, &packages);
            let scoped = crate::feed::ScopedFeedSources::new(feed.clone(), provenance.clone());
            // Always the provenance view, so the engine does not stay on the stub after `install_package`.
            let staleness: Arc<dyn crate::policy::StalenessSource> = Arc::new(scoped.clone());
            let severity: Arc<dyn crate::policy::SeveritySource> = if any_feed {
                Arc::new(scoped)
            } else {
                Arc::new(StaticSeverity::from_env(settings.mcp.dev_mode))
            };
            let quotes = Arc::new(crate::quotes::QuoteStore::new(settings.mcp.quote_ttl_s));
            let adapters: Vec<Arc<dyn crate::quotes::QuoteAdapter>> =
                crate::quotes::product_adapters();

            let pipeline = PipelineCtx {
                setup_cache: std::sync::Arc::new(crate::setup::cache::VerificationCache::new()),
                send_lock: Arc::new(tokio::sync::Mutex::new(())),
                send_gate: crate::writes::send_gate::SendGate::in_state_dir(&settings.state_dir()),
                orbit_hook: Arc::new(crate::orbit_hook::OrbitHook::default()),
                settings: settings.clone(),
                providers: providers.clone(),
                libraries: libraries.clone(),
                indexer: indexer.clone(),
                rehearsal: rehearsal.clone(),
                wallet: wallet.clone(),
                operator: operator_address,
                receipts,
                forks,
                audit,
                tenderly: tenderly.clone(),
                mandates,
                staleness,
                severity,
                quotes,
                adapters,
                feed: feed.clone(),
                provenance: provenance.clone(),
            };

            let presentation_store =
                crate::onboard::headless::PresentationStore::open(&settings.state_dir());
            Inner {
                settings: Arc::new(std::sync::RwLock::new(settings)),
                providers: Arc::new(std::sync::RwLock::new(providers)),
                libraries: Arc::new(std::sync::RwLock::new(libraries)),
                indexer,
                quick_setup_jobs: Default::default(),
                poll_status,
                feed,
                packages,
                credentials,
                #[cfg(feature = "write")]
                key_refusals: Default::default(),
                relay: Default::default(),
                relay_wake_at: Default::default(),
                provenance,
                feed_pollers,
                feed_poller_deaths: Mutex::new(Default::default()),
                feed_inline_attempts: Mutex::new(Default::default()),
                tool_list_announcement: Default::default(),
                context: Mutex::new(DynamicContext {
                    default_machine: default,
                }),
                signer_not_built: signer_not_built.into(),
                signer: Arc::new(std::sync::RwLock::new(SignerState {
                    info: signer_info,
                    wallet,
                    operator_address,
                })),
                tenderly,
                pipeline: Arc::new(std::sync::RwLock::new(pipeline)),
                presentations: presentation_store,
                first_swap_probe: Default::default(),
                unrooted: Arc::new(std::sync::RwLock::new(unrooted.clone())),
                makinax: std::sync::RwLock::new(makinax),
                owner_endpoint_failure: Arc::new(std::sync::RwLock::new(None)),
                observing: Arc::new(std::sync::RwLock::new(None)),
                lock_role: Arc::new(std::sync::RwLock::new(None)),
                acting_since: Default::default(),
                setup_verdicts: Arc::new(std::sync::Mutex::new(Default::default())),
                config_watch: Default::default(),
                config_write: Default::default(),
                reload: Default::default(),
                boot_restart_only: boot_restart_only.clone(),
                connections_not_used: std::sync::RwLock::new(connections_not_used.clone()),
            }
        };

        #[cfg(not(feature = "write"))]
        let inner = Inner {
            settings: Arc::new(std::sync::RwLock::new(settings)),
            providers: Arc::new(std::sync::RwLock::new(providers)),
            libraries: Arc::new(std::sync::RwLock::new(libraries)),
            indexer,
            poll_status,
            feed,
            packages,
            credentials,
            #[cfg(feature = "write")]
            key_refusals: Default::default(),
            #[cfg(feature = "write")]
            relay: Default::default(),
            #[cfg(feature = "write")]
            relay_wake_at: Default::default(),
            provenance,
            feed_pollers,
            feed_poller_deaths: Mutex::new(Default::default()),
            feed_inline_attempts: Mutex::new(Default::default()),
            tool_list_announcement: Default::default(),
            context: Mutex::new(DynamicContext {
                default_machine: default,
            }),
            unrooted: Arc::new(std::sync::RwLock::new(unrooted.clone())),
            makinax: std::sync::RwLock::new(makinax),
            owner_endpoint_failure: Arc::new(std::sync::RwLock::new(None)),
            observing: Arc::new(std::sync::RwLock::new(None)),
            lock_role: Arc::new(std::sync::RwLock::new(None)),
            acting_since: Default::default(),
            setup_verdicts: Arc::new(std::sync::Mutex::new(Default::default())),
            config_watch: Default::default(),
            config_write: Default::default(),
            reload: Default::default(),
            boot_restart_only: boot_restart_only.clone(),
            connections_not_used: std::sync::RwLock::new(connections_not_used.clone()),
        };

        Ok(Self {
            inner: Arc::new(inner),
            tool_router: Self::router_for(&unrooted, has_any_root),
        })
    }

    /// The tools a server with no rooted safe may offer.
    ///
    /// An allowlist: a tool added later stays hidden from the bootstrap surface until it is added
    /// here. Everything here describes the world, moves a safe toward a root, or maintains the install.
    pub const UNROOTED_TOOLS: &'static [&'static str] = &[
        "health_check",
        "verify_setup",
        "list_safes",
        "get_context",
        "set_context",
        "refresh_state",
        "self_update",
        // Catalog, install, compose: the path out of unrooted.
        "list_packages",
        "get_package",
        "audit_package",
        "install_package",
        "remove_package",
        "package_health",
        "compose_root",
        // Onboarding artifacts the owner signs; both are pure generators.
        "generate_onboarding_batch",
        #[cfg(feature = "write")]
        "get_reviewed_batch_status",
        #[cfg(feature = "write")]
        "simulate_reviewed_setup",
        #[cfg(feature = "write")]
        "get_watchdog_settings",
        #[cfg(feature = "write")]
        "prepare_operator_guardian_funding",
        #[cfg(feature = "write")]
        "get_operator_guardian_funding_status",
        #[cfg(feature = "write")]
        "execute_operator_guardian_funding",
        #[cfg(feature = "write")]
        "get_protection_plan",
        #[cfg(feature = "write")]
        "get_credential_quote",
        #[cfg(feature = "write")]
        "acquire_credential",
        #[cfg(feature = "write")]
        "enable_guardian_protection",
        #[cfg(feature = "write")]
        "get_setup_bridge_eligibility",
        #[cfg(feature = "write")]
        "apply_watchdog_settings",
        #[cfg(feature = "write")]
        "restart_watchdog",
        "export_module_state",
        // Mandate authoring is bootstrap work and executes nothing; the mandate is global.
        #[cfg(feature = "write")]
        "propose_global_mandate",
    ];

    /// The router this server exposes: every tool is offered, and execution tools refuse per safe
    /// with the reason and the way out (see [`Service::resolve_machine_rooted`]).
    fn router_for(unrooted: &BTreeMap<String, String>, has_any_root: bool) -> ToolRouter<Self> {
        if !has_any_root {
            tracing::info!(
                unrooted = unrooted.len(),
                safes = %unrooted.keys().cloned().collect::<Vec<_>>().join(", "),
                "no safe has an instruction root yet — every tool is still offered, and \
                 execution tools refuse PER SAFE with the reason and the way out"
            );
        }
        Self::combined_router()
    }

    /// One tool's full descriptor (name, description, input schema) for `orbit-mcp <tool> --help`,
    /// read from the same router the server advertises so generated help cannot drift.
    pub fn tool_descriptor(name: &str) -> Option<rmcp::model::Tool> {
        Self::combined_router()
            .list_all()
            .into_iter()
            .find(|t| t.name.as_ref() == name)
    }

    /// The published tool list, without a running service (the load-check mode answers `tools/list` from it).
    pub fn published_tools() -> Vec<rmcp::model::Tool> {
        Self::combined_router().list_all()
    }

    pub fn tool_names() -> Vec<String> {
        Self::combined_router()
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect()
    }

    /// `(tool count, serialized tools/list bytes)` for the startup line.
    pub fn tools_list_size(&self) -> (usize, usize) {
        let tools = self.tool_router.list_all();
        let bytes = serde_json::to_vec(&tools).map(|v| v.len()).unwrap_or(0);
        (tools.len(), bytes)
    }

    /// The tool names this server advertises, so a test can assert what an agent would see.
    pub fn offered_tool_names(&self) -> Vec<String> {
        self.tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect()
    }

    /// Why `safe` has no instruction root, if it has none: "not configured" and an actual load error need different remedies.
    pub fn unrooted_reason(&self, safe: &str) -> Option<String> {
        self.inner.unrooted.read().unwrap().get(safe).cloned()
    }

    /// Record that the approval rail is down. Called once at boot.
    pub fn record_owner_endpoint_failure(&self, why: String) {
        *self.inner.owner_endpoint_failure.write().unwrap() = Some(why);
    }

    /// Why approvals are unavailable, if they are.
    pub fn owner_endpoint_failure(&self) -> Option<String> {
        self.inner.owner_endpoint_failure.read().unwrap().clone()
    }

    /// Record that this process runs Observing. Called once at boot, where the boot log line is emitted.
    pub fn record_observing(&self, holder_pid: u32, reason: String) {
        *self.inner.observing.write().unwrap() = Some((holder_pid, reason));
    }

    /// Record the single-instance role this long-lived process acquired.
    ///
    /// Only for a process that stays alive to honour the role. A one-shot must not, even when it
    /// holds the lock: `cli::try_run` acquires it for the signing tools to exclude a second signer.
    pub fn record_role(&self, role: crate::single_instance::Role) {
        let observing = !role.is_acting();
        if let crate::single_instance::Role::Observing { holder_pid, reason } = &role {
            self.record_observing(*holder_pid, reason.clone());
        }
        *self.inner.lock_role.write().unwrap() = Some(role);
        {
            let mut since = self.inner.acting_since.write().unwrap();
            *since = if observing {
                None
            } else {
                Some(since.unwrap_or_else(|| chrono::Utc::now().timestamp()))
            };
        }
        if observing {
            self.stop_feed_pollers();
        } else {
            self.start_feed_pollers();
            self.spawn_feed_poll_publisher();
        }
        if !observing {
            // Finish any module re-plan a crash left half-done.
            self.spawn_finish_pending_replans();
            return;
        }
        // Watch for the holder's exit, so an operator who kills a wedged holder gets a working Orbit
        // rather than one still naming a dead pid.
        //
        // `try_current` because this is also reachable from tests with no runtime.
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                if svc.reevaluate_instance_role().await {
                    break; // promoted; nothing left to watch for
                }
            }
        });
    }

    /// Re-decide whether this process may act, and promote it if so. Runs on every `health_check`
    /// and on a timer. Returns true only on the transition, so the caller can log it once.
    pub async fn reevaluate_instance_role(&self) -> bool {
        self.reevaluate_instance_role_in(&self.state_dir()).await
    }

    /// The body of [`Self::reevaluate_instance_role`], against an explicit state directory so a test
    /// does not touch the developer's real `~/.orbit`.
    async fn reevaluate_instance_role_in(&self, state_dir: &std::path::Path) -> bool {
        // Decide and claim under the write lock, so two concurrent requests cannot both promote and
        // spawn two sets of pollers. Nothing is awaited while it is held.
        let promoted = {
            let mut guard = self.inner.lock_role.write().unwrap();
            // `None` means this process never took a role (a one-shot CLI service); it must never promote.
            let Some(current) = guard.as_ref() else {
                return false;
            };
            match crate::single_instance::reevaluate(state_dir, current) {
                Some(new_role) => {
                    *guard = Some(new_role);
                    true
                }
                None => false,
            }
        };
        if !promoted {
            return false;
        }
        *self.inner.observing.write().unwrap() = None;
        // The acting role starts now, so the `mcp` heartbeat's startup window (`mcp_heartbeat_starting`)
        // is this one and closes on time like `record_role`'s.
        *self.inner.acting_since.write().unwrap() = Some(chrono::Utc::now().timestamp());
        tracing::warn!(
            "PROMOTED — the process that held this state directory is gone, and this one has \
             taken over. The portfolio poller, CCTP claim signing and the owner endpoint are \
             starting now. No restart was needed."
        );
        let (tool_count, tools_list_bytes) = self.tools_list_size();
        crate::startup_diag::log(&crate::startup_diag::StartupFacts {
            mode: "normal",
            role: "acting".into(),
            holder_pid: None,
            tool_count,
            tools_list_bytes: Some(tools_list_bytes),
        });
        self.start_feed_pollers();
        self.spawn_poller();
        self.spawn_feed_poll_publisher();
        #[cfg(feature = "write")]
        match self.spawn_owner_endpoint().await {
            Ok(Some(port)) => tracing::info!(port, "owner endpoint listening (127.0.0.1 only)"),
            Ok(None) => tracing::info!("owner endpoint disabled by config"),
            Err(e) => {
                tracing::error!(
                    error = %e,
                    "promoted, but the owner endpoint did not start — approvals remain \
                     unavailable"
                );
                self.record_owner_endpoint_failure(e.to_string());
            }
        }
        true
    }

    /// The most recent time any installed curator feed answered this process: the youngest
    /// `last_answer_age_s` of the `health_check.feeds` rows.
    pub fn last_feed_poll_unix(&self) -> Option<i64> {
        self.installed_feed_observations()
            .into_iter()
            .filter_map(|(_, _, _, _, contact)| contact)
            .max()
    }

    /// Publish this acting process's last feed answer for observers.
    pub fn publish_feed_poll_once(&self) {
        if let Some(t) = self.last_feed_poll_unix() {
            // Stamped with this pid: an observer reports the age only when the publisher is the current acting holder.
            crate::reliability::beat_stamped(
                &crate::reliability::heartbeat_dir_in(&self.state_dir()),
                crate::reliability::FEED_POLL_HEARTBEAT,
                t,
                std::process::id(),
            );
        }
    }

    fn spawn_feed_poll_publisher(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            loop {
                svc.publish_feed_poll_once();
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
    }

    /// Who acts for this state directory, from this process's point of view: the acting server, its pid, and the last feed poll.
    pub fn instance_report(&self) -> serde_json::Value {
        let now = chrono::Utc::now().timestamp();
        let me = std::process::id();
        let role = self.inner.lock_role.read().unwrap().clone();
        match role {
            Some(crate::single_instance::Role::Acting { .. }) => serde_json::json!({
                "role": "acting",
                "this_pid": me,
                "acting_pid": me,
                "last_feed_poll_age_s": self.last_feed_poll_unix().map(|t| (now - t).max(0)),
            }),
            Some(crate::single_instance::Role::Observing { holder_pid, .. }) => {
                let holder = crate::single_instance::acting_holder(&self.state_dir());
                let acting_pid = holder.as_ref().map(|h| h.pid).unwrap_or(holder_pid);
                let feed_age = crate::reliability::stamped_beat_age(
                    &crate::reliability::heartbeat_dir_in(&self.state_dir()),
                    crate::reliability::FEED_POLL_HEARTBEAT,
                    now,
                    acting_pid,
                );
                serde_json::json!({
                    "role": "observing",
                    "this_pid": me,
                    "acting_pid": acting_pid,
                    "acting_kind": holder.as_ref().and_then(|h| h.kind).map(|k| k.as_str()),
                    "acting_version": holder.as_ref().and_then(|h| h.version.clone()),
                    "last_feed_poll_age_s": feed_age,
                })
            }
            None => serde_json::json!({
                "role": "none",
                "this_pid": me,
                "acting_pid": crate::single_instance::acting_holder(&self.state_dir()).map(|h| h.pid),
            }),
        }
    }

    /// Everything that blocks a capability, as `health_check` entries (status + consequence + remedy).
    /// Empty means nothing known is blocking.
    pub fn blocking_entries(&self) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        if let Some(why) = self.owner_endpoint_failure() {
            // "This process is not serving the page" and "the page is unreachable" are different facts:
            // when another process serves it, approvals are not blocked.
            let served_elsewhere = why.contains("already serving the owner page");
            out.push(serde_json::json!({
                "what": "owner_endpoint",
                "status": if served_elsewhere { "informational" } else { "blocking" },
                "error": why,
                "consequence": if served_elsewhere {
                    "this process does not serve the owner page; the process that does still \
                     approves confirmations and signs mandates, so nothing is queued"
                } else {
                    "no confirmation can be approved and no mandate can be signed until this is \
                     fixed; above-threshold actions queue and never resolve"
                },
                "remedy": if served_elsewhere {
                    "nothing to fix — if the owner closed the owner page, tell them to reopen it; \
                     never paste or build its link"
                } else {
                    "fix the bind error (usually the port is taken — find the holder with \
                     `lsof -nP -iTCP:<port> -sTCP:LISTEN`) and restart"
                },
            }));
        }
        if let Some((holder_pid, reason)) = self.inner.observing.read().unwrap().clone() {
            // `reason` is empty on the ordinary path (`single_instance::acquire` only fills it when it
            // could not write its own lock); state the actual reason and append the detail when there is one.
            let reason = if reason.trim().is_empty() {
                format!("another Orbit (pid {holder_pid}) already holds this state directory")
            } else {
                format!(
                    "another Orbit (pid {holder_pid}) already holds this state \
                     directory{reason}"
                )
            };
            // A second live agent app sharing this Orbit is a legitimate setup; it reads as observing, never as something to fix.
            let holder = crate::single_instance::acting_holder(&self.state_dir());
            let live_host = holder.as_ref().and_then(|h| h.kind)
                == Some(crate::single_instance::HolderKind::McpHost);
            // After an upgrade the older build can keep acting. A version gap is something to fix, whoever holds the lock.
            let holder_version = holder.and_then(|h| h.version);
            if let Some(gap) = crate::single_instance::VersionGap::of(holder_version.as_deref()) {
                let theirs = holder_version.unwrap_or_default();
                out.push(serde_json::json!({
                    "what": "instance_role",
                    "status": "blocking",
                    "role": "observing",
                    "holder_pid": holder_pid,
                    "acting_version": theirs,
                    "this_version": env!("CARGO_PKG_VERSION"),
                    "reason": reason,
                    "disabled": ["portfolio poller", "standing feed pollers", "CCTP claim signing", "owner endpoint"],
                    "not_disabled": ["reads", "simulations", "inline feed fetch on write"],
                    "consequence": gap.consequence(&theirs),
                    "remedy": gap.remedy(),
                }));
                return out;
            }
            out.push(serde_json::json!({
                "what": "instance_role",
                "status": if live_host { "informational" } else { "blocking" },
                "role": "observing",
                "holder_pid": holder_pid,
                "reason": reason,
                // Observing keeps no standing feed pollers; writes still inline-fetch. If market data looks
                // stale here, ask the acting process's health_check.
                "disabled": ["portfolio poller", "standing feed pollers", "CCTP claim signing", "owner endpoint"],
                "not_disabled": ["reads", "simulations", "inline feed fetch on write"],
                "consequence": if live_host {
                    "another agent app is connected to this Orbit and acts for it; this one reads \
                     and simulates. Two agent apps on one Orbit is fine: one acts."
                } else {
                    "this process reads and simulates but cannot act — the pid above is the \
                     ACTING Orbit for this state directory. Standing feed pollers run only on \
                     that acting process."
                },
                "remedy": if live_host {
                    "nothing to fix. If the acting app closes, this one takes over by itself \
                     within the minute. Never stop another Orbit process."
                } else {
                    "use the acting process (its session serves the owner page). When it exits, \
                     this process takes over by itself on its next health_check or within the \
                     minute. No restart is required. Never stop another Orbit process."
                },
            }));
        }
        out
    }

    /// All registered tools for this build: read tools always, write tools only when the `write`
    /// feature is compiled in.
    ///
    /// Annotated here, at the one funnel every caller goes through (the advertised list,
    /// `tool_names`, `tool_descriptor`, the CLI help); the table in [`annotations`] is the single
    /// statement of what each tool does.
    fn combined_router() -> ToolRouter<Self> {
        let mut router = Self::routes();
        for route in router.map.values_mut() {
            route.attr.annotations = annotations::for_tool(&route.attr.name);
            // One Safe identity shape; the older shapes stay, marked.
            route.attr.input_schema = std::sync::Arc::new(identity_compat::published_schema(
                &route.attr.name,
                &route.attr.input_schema,
            ));
            // The read-only build offers chat only.
            #[cfg(not(feature = "write"))]
            if route.attr.name == "record_onboarding_surface" {
                route.attr.description =
                    Some(crate::onboard::surface::READ_ONLY_SURFACE_DESCRIPTION.into());
            }
        }
        router
    }

    fn routes() -> ToolRouter<Self> {
        Self::product_routes() + makinax_surface::router()
    }

    /// The tools this product implements itself: every route except the
    /// makinaX allowlist.
    pub fn product_tool_names() -> Vec<String> {
        Self::product_routes()
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect()
    }

    fn product_routes() -> ToolRouter<Self> {
        #[cfg(feature = "write")]
        {
            Self::tool_router()
                + Self::guide_tool_router()
                + Self::package_tool_router()
                + Self::onboard_tool_router()
                + Self::gas_tool_router()
                + Self::core_hype_tool_router()
                + Self::base_gas_top_up_tool_router()
                + Self::portal_link_tool_router()
                + Self::portal_lifecycle_tool_router()
                + Self::routine_check_tool_router()
                + Self::hyperliquid_signer_tool_router()
                + Self::activation_tool_router()
                + Self::hl_account_tool_router()
                + Self::protective_orders_tool_router()
                + Self::perp_order_tool_router()
                + Self::allowlist_tool_router()
                + Self::perp_permissions_tool_router()
                + Self::perp_market_data_tool_router()
                + Self::migrate_tool_router()
                + Self::read_tool_router()
                + Self::setup_tool_router()
                + Self::compose_tool_router()
                + Self::owner_tool_router()
                + Self::write_tool_router()
                + Self::credential_tool_router()
                + Self::first_action_tool_router()
                + Self::package_selection_tool_router()
                + Self::root_update_tool_router()
                + Self::checkout_tool_router()
                + Self::subscription_checkout_tool_router()
                + Self::renewal_tool_router()
                + Self::setup_funding_tool_router()
                + Self::owner_change_tool_router()
                + Self::gas_route_tool_router()
                + Self::funding_plan_tool_router()
                + Self::plan_move_tool_router()
                + Self::unused_wallet_tool_router()
                + Self::owner_chat_tool_router()
                + Self::owner_console_read_tool_router()
                + Self::vat_checkout_tool_router()
                + Self::vat_receipt_tool_router()
                + Self::open_tools_tool_router()
                + Self::what_changed_tool_router()
        }
        #[cfg(not(feature = "write"))]
        {
            Self::tool_router()
                + Self::guide_tool_router()
                + Self::package_tool_router()
                + Self::onboard_tool_router()
                + Self::gas_tool_router()
                + Self::allowlist_tool_router()
                + Self::perp_permissions_tool_router()
                + Self::perp_market_data_tool_router()
                + Self::migrate_tool_router()
                + Self::read_tool_router()
                + Self::setup_tool_router()
                + Self::compose_tool_router()
                + Self::owner_tool_router()
                + Self::vat_receipt_tool_router()
                + Self::what_changed_tool_router()
        }
    }

    /// Snapshot-clone of the current settings; consumers never hold the guard.
    pub(crate) fn settings(&self) -> Settings {
        self.inner.settings.read().unwrap().clone()
    }

    /// The chain ids this Orbit runs Safes on: the fleet a bridge lane must connect for the lane to need a mandate.
    pub(crate) fn fleet_chain_ids(&self) -> std::collections::BTreeSet<u64> {
        self.settings()
            .machines
            .values()
            .filter_map(|m| crate::chain::chain_id_for(&m.chain))
            .collect()
    }

    /// Do these package ids need a mandate first? Read from the packages installed on `machine`.
    /// An id not installed there needs one, unless it is one of the two corridor packages Orbit
    /// installs on every first sitting (fail closed, as execution does).
    ///
    /// A selection whose saved Token Transfers or Gas Top Up settings pay anyone but this
    /// Safe's own operator and guardian needs one too: execution never runs such a transfer
    /// without signed limits (`corridor::pays_outside`).
    pub(crate) fn mandate_required_for_ids(
        &self,
        machine: &str,
        ids: impl IntoIterator<Item = String>,
    ) -> bool {
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let fleet = self.fleet_chain_ids();
        let ids: Vec<String> = ids.into_iter().collect();
        ids.iter()
            .any(|id| match installed.iter().find(|p| &p.package_id == id) {
                Some(p) => crate::onboard::corridor::package_requires_mandate(&p.manifest, &fleet),
                None => {
                    id != crate::onboard::corridor::STARTER_KIT
                        && id != crate::onboard::corridor::BASIC_OPS
                }
            })
            || self.settings_pay_outside(machine, &ids)
    }

    /// The saved transfer settings of `ids` on `machine` pay a recipient that is not the
    /// Safe's own operator or guardian (see `corridor::settings_pay_outside`).
    pub(crate) fn settings_pay_outside(&self, machine: &str, ids: &[String]) -> bool {
        let settings = self.settings();
        let Some(cfg) = settings.machines.get(machine) else {
            return false;
        };
        let state = settings.state_dir();
        crate::onboard::corridor::settings_pay_outside(
            &state,
            cfg,
            ids,
            &crate::onboard::corridor::own_keys(cfg, &state, self.signer_operator()),
        )
    }

    /// This Service's state directory. Callers outside this module must not use the process-global free function.
    pub(crate) fn state_dir(&self) -> std::path::PathBuf {
        self.inner.settings.read().unwrap().state_dir()
    }

    /// Whether a network connection is loaded for `chain`.
    #[cfg(feature = "write")]
    pub(crate) fn has_provider(&self, chain: &str) -> bool {
        self.providers().get(chain).is_ok()
    }

    fn providers(&self) -> Providers {
        // Within a plan's pricing, the chosen networks' reads too.
        #[cfg(feature = "write")]
        if let Ok(p) = chosen_networks::PRICING.try_with(Providers::clone) {
            return p;
        }
        self.inner.providers.read().unwrap().clone()
    }

    /// Whether the operator has a transaction the network accepted but has not mined yet (its
    /// pending nonce is ahead of its latest). A setup send reported as failed may still be one
    /// of those. `None` when unreadable.
    #[cfg(feature = "write")]
    pub(crate) async fn operator_send_pending(&self, chain: &str) -> Option<bool> {
        use alloy::providers::Provider as _;
        let operator = self.pipeline().operator?;
        let providers = self.providers();
        let provider = providers.get(chain).ok()?;
        let read = async {
            let pending = provider
                .get_transaction_count(operator)
                .pending()
                .await
                .ok()?;
            let latest = provider
                .get_transaction_count(operator)
                .latest()
                .await
                .ok()?;
            Some(pending > latest)
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), read)
            .await
            .ok()
            .flatten()
    }

    /// What became of an unconfirmed setup send (see `last_run::send_fate`), read on the endpoint the
    /// setup run uses (the first configured one), not the hedged read set. `None` claims nothing.
    #[cfg(feature = "write")]
    pub(crate) async fn operator_send_fate(
        &self,
        chain: &str,
        rec: &crate::onboard::last_run::BroadcastRecord,
    ) -> Option<crate::onboard::last_run::SendFate> {
        use alloy::providers::Provider as _;
        let operator = self.pipeline().operator?;
        let settings = self.settings();
        let endpoint = settings.rpc_urls.get(chain)?.list().into_iter().next()?;
        let url: alloy::transports::http::reqwest::Url = endpoint.parse().ok()?;
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http(url)
            .erased();
        let hash: alloy::primitives::B256 = rec.tx_hash.as_deref()?.parse().ok()?;
        let read = async {
            let known = provider
                .get_transaction_by_hash(hash)
                .await
                .ok()
                .map(|tx| tx.is_some());
            let latest = provider.get_transaction_count(operator).latest().await.ok();
            let pending = provider
                .get_transaction_count(operator)
                .pending()
                .await
                .ok();
            (known, latest, pending)
        };
        let (known, latest, pending) =
            tokio::time::timeout(std::time::Duration::from_secs(5), read)
                .await
                .ok()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // Standard RPC cannot say which transaction mined at a given nonce, so the holder is unknown
        // and a used nonce reads as Gone, never as Replaced.
        crate::onboard::last_run::send_fate(
            rec,
            now,
            crate::onboard::executor::CONFIRMATION_WAIT_S,
            known,
            latest,
            pending,
            None,
        )
    }

    /// The makinaX server the allowlisted makinaX tools run on, as of now.
    fn makinax(&self) -> Arc<makinax_mcp_server::MakinaxService> {
        self.inner.makinax.read().unwrap().clone()
    }

    /// Orbit's quick-setup receipt store, derived from this Service's `Settings::state_dir`, never
    /// the process-global free function.
    #[cfg(feature = "write")]
    pub(crate) fn quick_setup_store(&self) -> crate::onboard::quick_setup::Store {
        crate::onboard::quick_setup::Store::new(self.settings().state_dir().join("quick-setup"))
    }

    /// Every verdict for one chain, through the one gatherer, so the wizard's rail endpoint and
    /// `get_onboarding_status` ask the same questions of the same store with the same skip decision.
    #[cfg(feature = "write")]
    fn setup_skip_decision(&self, chain: &str) -> crate::onboard::quick_setup::SkipDecision {
        let mandate = self.pipeline().mandates.active_global();
        // The recorded selection's need, read the way the run reads it once the packages are installed.
        // No recorded selection means nothing needs a mandate.
        let need = crate::onboard::setup_plan::resolve(&self.settings().state_dir(), chain)
            .ok()
            .flatten()
            .map(|plan| self.setup_selection_mandate_need_offline(chain, &plan))
            .unwrap_or(crate::onboard::corridor::MandateNeed::None);
        let state = self.settings().state_dir();
        // The agent key this Orbit uses now; with none, a Safe not created yet is not covered.
        let operator = self.signer_state().operator_address;
        crate::onboard::quick_setup::SkipDecision::from_mandate_for(
            mandate.as_ref(),
            chain,
            self.configured_safe_for_chain(chain).as_deref(),
            need,
            operator.map(|op| (state.as_path(), op)),
        )
    }

    /// Write-only, like its only caller: the rail endpoint lives in `crate::owner`, which is
    /// `#[cfg(feature = "write")]`. `get_onboarding_status` keeps its own skip decision.
    #[cfg(feature = "write")]
    /// Returns the operator alongside the verdicts: the rail names the address the user must fund,
    /// and the funding verdict was decided by reading that same address's balance.
    pub(crate) async fn quick_setup_verdicts(
        &self,
        chain: &str,
    ) -> (
        Option<Address>,
        Option<Address>,
        Vec<(
            crate::onboard::quick_setup::QuickSetupState,
            crate::onboard::quick_setup::StepVerdict,
        )>,
    ) {
        let skip = self.setup_skip_decision(chain);

        let http = crate::feed::curator_http_client();
        let providers = self.providers();
        let operator = self.signer_operator();
        let (safe, mut verdicts) = crate::onboarding_quick_setup::verdicts_for_chain(
            &self.quick_setup_store(),
            &http,
            chain,
            operator,
            providers.get(chain).map_err(Into::into),
            &skip,
        )
        .await;
        self.mandate_wait_needs_a_proposal(chain, &mut verdicts);
        (operator, safe, verdicts)
    }

    /// The completion screen's first-swap line (write build): the live probe through the cache.
    ///
    /// Quote side only, store untouched: the probe path carries no QuoteStore, so nothing here can
    /// mint a `quote_id`. Table gap, config gap and market reason get separate sentences.
    #[cfg(feature = "write")]
    pub(crate) async fn first_swap_status(
        &self,
        chain: &str,
    ) -> Option<crate::onboard::driver_api::FirstSwap> {
        use crate::onboard::driver_api::FirstSwap;
        use crate::onboard::first_swap as fs;
        let Some(chain_id) = crate::chain::chain_id_for(chain) else {
            return Some(FirstSwap::Unavailable {
                why: format!("chain `{chain}` has no known chain id, so no quote can be asked"),
            });
        };
        let (weth, usdc) = match fs::probe_pair(chain_id) {
            Ok(p) => p,
            Err(gap) => return Some(gap),
        };
        let ctx = self.pipeline();
        if ctx.adapters.is_empty() {
            // The config gap, distinct from market reasons: the remedy is configuration, not retry.
            return Some(FirstSwap::Unavailable {
                why: "no quote adapters are configured on Orbit — add a `swappers` entry to the safe's config (kyber) before the first swap. A setup gap, not a market outage"
                    .into(),
            });
        }
        // The module is the swap's sender and receiver, read from this chain's own receipt.
        let module = self
            .quick_setup_store()
            .get(
                chain,
                crate::onboard::quick_setup::QuickSetupState::ModuleDeployed,
            )
            .ok()
            .flatten()
            .and_then(|r| r.actual);
        let Some(module) = module else {
            return Some(FirstSwap::Unavailable {
                why: "the module address could not be read from this chain's receipts, so no quote request can be built — a state gap, not a market outage"
                    .into(),
            });
        };
        let (verdict, launch) = self.inner.first_swap_probe.read(chain);
        if launch {
            // Awaited on the launching call: a one-shot client drops the Service, which would leave
            // `first_swap` at `checking` forever. Concurrent polls still see `Checking` from the in-flight
            // slot. `best_quote` bounds each adapter at 10s; the cache deadline covers a panicked task.
            let adapters = ctx.adapters.clone();
            let chain_s = chain.to_string();
            let req = crate::quotes::QuoteRequest {
                chain: &chain_s,
                input_token: weth,
                output_token: usdc,
                input_amount: fs::probe_amount(),
                slippage_bps: 50,
                module,
            };
            let result = fs::probe(&adapters, &req).await;
            self.inner.first_swap_probe.record(&chain_s, result.clone());
            return Some(result);
        }
        Some(verdict)
    }

    /// Snapshot-clone of the signer cell; guards are never held across an `.await`.
    #[cfg(feature = "write")]
    fn signer_state(&self) -> SignerState {
        self.inner.signer.read().unwrap().clone()
    }

    /// Test fixtures: the agent's own wallet address, as if its keystore were loaded.
    #[cfg(all(test, feature = "write"))]
    pub(crate) fn set_test_operator(&self, operator: Option<Address>) {
        self.inner.signer.write().unwrap().operator_address = operator;
    }

    fn libraries(&self) -> Arc<BTreeMap<String, InstructionLibrary>> {
        self.inner.libraries.read().unwrap().clone()
    }

    /// The warm-fork manager, so `main` can kill its children before `process::exit` skips their
    /// destructors. Write-only: the read-only build spawns no forks.
    #[cfg(feature = "write")]
    pub fn fork_manager(&self) -> std::sync::Arc<crate::writes::ForkManager> {
        self.inner.pipeline.read().unwrap().forks.clone()
    }

    /// The governing mandate's caps for a safe, with a label saying where they came from, for the
    /// batch review's owner-target section. `None` means no mandate governs (or this build cannot read one).
    fn governing_caps_for_review(
        &self,
        machine: &str,
    ) -> (
        Option<(
            std::collections::BTreeMap<String, String>,
            std::collections::BTreeMap<String, String>,
        )>,
        String,
    ) {
        #[cfg(feature = "write")]
        {
            match crate::pipeline::governing_mandate(&self.pipeline(), machine, "OPEN") {
                Some((m, stamp)) => (
                    Some((m.caps.per_target, m.caps.per_target_daily)),
                    stamp.summary(),
                ),
                None => (None, "no active mandate governs this safe".into()),
            }
        }
        #[cfg(not(feature = "write"))]
        {
            let _ = machine;
            (
                None,
                "read-only build: the governing mandate is not readable here".into(),
            )
        }
    }

    /// The owner-target consent section for the batch that installs this safe's persisted caliber:
    /// the owner leaves, each with the governing cap beside it. `null` when there are none.
    fn owner_target_review(&self, machine: &str) -> serde_json::Value {
        let leaves: Vec<crate::packages::provenance::OwnerLeaf> =
            match crate::compose::load_caliber(&self.settings().state_dir(), machine) {
                Some(sc) => crate::packages::provenance::owner_leaves_of(&sc.doc)
                    .into_values()
                    .collect(),
                None => Vec::new(),
            };
        let (caps, source) = self.governing_caps_for_review(machine);
        serde_json::json!(crate::owner_targets::review_rows(
            &leaves,
            caps.as_ref().map(|(a, b)| (a, b)),
            &source
        ))
    }

    /// The show-time presentation store.
    #[cfg(feature = "write")]
    pub(crate) fn presentations(&self) -> &crate::onboard::headless::PresentationStore {
        &self.inner.presentations
    }

    /// Snapshot of the write pipeline context (cheap: Arcs + small configs).
    #[cfg(feature = "write")]
    pub(crate) fn pipeline(&self) -> PipelineCtx {
        let mut ctx = self.inner.pipeline.read().unwrap().clone();
        // Within a plan's pricing, the chosen networks' reads too.
        if let Ok(p) = chosen_networks::PRICING.try_with(Providers::clone) {
            ctx.providers = p;
        }
        ctx
    }

    /// The shared pipeline handle that `refresh_state` swaps under and the owner endpoint
    /// snapshots per request. Handed to `owner::spawn` through [`crate::owner::Substrate::Orbit`].
    #[cfg(feature = "write")]
    pub(crate) fn pipeline_handle(&self) -> Arc<std::sync::RwLock<PipelineCtx>> {
        self.inner.pipeline.clone()
    }

    /// Public snapshot for the in-process owner-endpoint tests, which need the same indexer/mandate
    /// handles the server uses. Same value as [`Self::pipeline`].
    #[cfg(feature = "write")]
    pub fn pipeline_snapshot(&self) -> PipelineCtx {
        self.pipeline()
    }

    /// Inline-fill the feed cache for `machine`'s governing feeds before a severity-gated
    /// evaluation, so a one-shot CLI call or a just-started server sees real curator data.
    /// Best-effort and idempotent (skips feeds already verified).
    #[cfg(feature = "write")]
    async fn ensure_feeds_fresh(&self, machine: &str) {
        let settings = self.settings();
        let Some(cfg) = settings.machines.get(machine) else {
            return;
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return;
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        ensure_feeds_fresh_impl(
            machine,
            chain_id,
            &installed,
            &self.inner.feed,
            &self.inner.credentials,
            cfg.safe,
            false,
            &self.inner.feed_inline_attempts,
        )
        .await;
    }

    /// Before a read shows market data, fill the feed cache the way a write does. `refresh` skips the
    /// back-off. Returns the feeds a fetch was attempted for in this call.
    pub(crate) async fn fill_feeds_for_read(
        &self,
        machine: &str,
        refresh: bool,
    ) -> std::collections::BTreeSet<String> {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return Default::default();
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return Default::default();
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        ensure_feeds_fresh_impl(
            machine,
            chain_id,
            &installed,
            &self.inner.feed,
            &self.inner.credentials,
            cfg.safe,
            refresh,
            &self.inner.feed_inline_attempts,
        )
        .await
    }

    /// Readiness checks measure the provider even in a cold CLI or observer, using the same
    /// authenticated, signature-verifying client as standing pollers; a failed fetch cannot freshen retained data.
    #[cfg(feature = "write")]
    async fn refresh_setup_feeds(&self, machine: &str) {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return;
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return;
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        ensure_feeds_fresh_impl(
            machine,
            chain_id,
            &installed,
            &self.inner.feed,
            &self.inner.credentials,
            cfg.safe,
            true,
            &self.inner.feed_inline_attempts,
        )
        .await;
    }

    /// Inline-refresh the acting machine's NAV snapshot before a policy evaluation when it is absent or
    /// stale, so a global-cap decision (which divides by fleet NAV) is not made on missing data.
    /// Bounded to one live read; `global_gate` reports when other snapshots are missing.
    /// Best-effort: a failed read leaves the cached snapshot in place.
    #[cfg(feature = "write")]
    async fn ensure_nav_fresh(&self, machine: &str) {
        // A governed Safe with no snapshot, or one predating `nav_decimals`, makes
        // `caps.daily_deployment.unevaluable` deny every increase on every Safe. Read only those,
        // the same bounded way an activation does.
        if let Some(global) = self.pipeline().mandates.active_global() {
            let settings = self.settings();
            let missing = {
                let g = self.inner.indexer.lock().unwrap();
                safes_missing_scale(
                    &global.mandate.safes,
                    |s| settings.machines.contains_key(s),
                    |s| matches!(g.latest_snapshot(s), Ok(Some(row)) if row.nav_decimals.is_some()),
                )
            };
            if !missing.is_empty() {
                let _ = crate::owner::self_heal_snapshots(&self.pipeline(), &missing).await;
            }
        }
        let interval = self.settings().mcp.poll_interval_s;
        let now = chrono::Utc::now().timestamp();
        let Ok(cfg) = self.machine_cfg(machine) else {
            return;
        };
        let latest = { self.inner.indexer.lock().unwrap().latest_snapshot(machine) };
        let stale = match latest {
            // A transfer that landed after the snapshot makes it stale.
            Ok(Some(row)) => {
                snapshot_needs_refresh(row.ts_unix, now, interval, &row.nav)
                    || crate::portfolio::reading_misses_a_transfer(
                        &self.inner.indexer,
                        &row,
                        &cfg.chain,
                    )
            }
            _ => true, // absent → refresh
        };
        if !stale {
            return;
        }
        let Ok(libs) = self.library_map(machine) else {
            return;
        };
        let Some(lib) = libs.get(machine) else { return };
        match self.providers().get(&cfg.chain) {
            Ok(provider) => {
                // The outcome is kept: the refresh remembers a failure in plain words (`last_refresh_failure`),
                // so a refusal that leaves this Safe out of the total says why; the provider text goes to the
                // log only, redacted. Bounded like a background poll.
                if let Err(e) = crate::portfolio::reread_within(
                    Some(std::time::Duration::from_secs(
                        crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S,
                    )),
                    crate::portfolio::refresh_snapshot_on(
                        machine,
                        &cfg,
                        lib,
                        provider,
                        self.providers().endpoints(&cfg.chain).unwrap_or(&[]),
                        cfg.read_operator(self.signer_operator()),
                        &self.inner.indexer,
                        interval,
                    ),
                )
                .await
                {
                    tracing::warn!(machine, error = %crate::redact::url(&e.to_string()), "inline NAV refresh failed before policy");
                }
            }
            Err(_) => crate::portfolio::note_refresh_failure(
                machine,
                "its network connection isn't set up on this computer".into(),
            ),
        }
    }

    /// Fetch and verify the package catalog from the configured URL.
    async fn fetch_catalog(
        &self,
        settings: &Settings,
    ) -> Result<crate::packages::catalog::Catalog, McpError> {
        self.fetch_catalog_with(settings, None).await
    }

    /// Same as [`Self::fetch_catalog`], with an optional extra bearer (a caller-supplied `api_key`
    /// on `install_package` that is not yet stored).
    async fn fetch_catalog_with(
        &self,
        settings: &Settings,
        extra_bearer: Option<&str>,
    ) -> Result<crate::packages::catalog::Catalog, McpError> {
        let configured = settings.packages.catalog_url.as_deref().ok_or_else(|| {
            McpError::invalid_params(
                format!(
                    "no package catalog configured — add this to your config (an https URL or a local catalog.json path):\n\n[packages]\ncatalog_url = \"{}\"\n\nThat is the documented default: the Dialectic feed's catalog, read with your access key. The catalog host is untrusted by design — every manifest is verified against its curator signature at fetch time. Configs written by a current `orbit-mcp init` already have this line.",
                    crate::packages::catalog::default_catalog_url()
                ),
                None,
            )
        })?;
        let (url, bearer) = self.effective_catalog_fetch(configured, extra_bearer)?;
        let catalog = crate::packages::catalog::fetch_catalog_auth(
            &url,
            &settings.packages.trusted_curators,
            bearer.as_deref(),
        )
        .await
        .map_err(|e| {
            // The owner page words these by code. An unreachable or busy catalog carries its code too,
            // and each says whether a retry can help.
            McpError::internal_error(crate::redact::scrub(&e.to_string()), e.server_side_data())
        })?;
        self.reverify_legacy_installs(settings, &catalog);
        Ok(catalog)
    }

    /// A catalog read Orbit made anyway completes every earlier-Orbit install it exactly matches
    /// (see `PackageRegistry::reverify_from_catalog`). Best effort: a registry that cannot be
    /// updated keeps the "install again" message.
    fn reverify_legacy_installs(
        &self,
        settings: &Settings,
        catalog: &crate::packages::catalog::Catalog,
    ) {
        for machine in settings.machines.keys() {
            match self.inner.packages.reverify_from_catalog(
                machine,
                catalog,
                &settings.packages.trusted_curators,
            ) {
                Ok(healed) if !healed.is_empty() => {
                    tracing::info!(safe = %machine, packages = ?healed, "earlier installs checked against the pinned curator");
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(safe = %machine, error = %crate::redact::scrub(&e.to_string()), "earlier installs could not be checked against the catalog");
                }
            }
        }
    }

    /// Installs still waiting to be checked against the pinned curator, per Safe, in plain words with the next step.
    pub(crate) fn installs_needing_recheck(&self, settings: &Settings) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        for machine in settings.machines.keys() {
            let installed = self.inner.packages.list(machine).unwrap_or_default();
            for p in &installed {
                if matches!(
                    p.pinned_trust(&settings.packages.trusted_curators),
                    crate::packages::registry::InstallTrust::NeedsReverification
                ) {
                    out.push(serde_json::json!({
                        "safe": machine,
                        "package_id": p.package_id,
                        "state": "needs_recheck",
                        "message": crate::packages::registry::reverification_message(&[p.package_id.as_str()]),
                    }));
                }
            }
        }
        out
    }

    /// Where a catalog read goes and which key it carries: the Dialectic curator's key (never
    /// another curator's), sent only to the origin it was accepted at, never over plain `http://`
    /// except loopback, and a caller-supplied key under the same rule ([`catalog_request`]).
    /// The feed's catalog and git-hosted URLs need that key and are refused without it.
    /// `file://` stays as configured.
    ///
    /// [`catalog_request`]: crate::packages::catalog::catalog_request
    pub(crate) fn effective_catalog_fetch(
        &self,
        configured: &str,
        extra_bearer: Option<&str>,
    ) -> Result<(String, Option<String>), McpError> {
        use crate::packages::catalog::{FEED_CURATOR, catalog_request, git_hosted_catalog_refusal};
        let cred = self.inner.credentials.curator_credential(FEED_CURATOR);
        let stored = cred
            .as_ref()
            .map(|c| (c.api_key.as_str(), c.validated_against.as_deref()));
        catalog_request(configured, stored, extra_bearer).ok_or_else(|| {
            McpError::invalid_params(format!("REFUSED: {}", git_hosted_catalog_refusal()), None)
        })
    }

    /// Every installed position whose instruction template declares a debt leg.
    ///
    /// Read from the template's own `is_debt: true` at the pinned integrations ref, the declaration
    /// the policy engine enforces `allow_debt_positions` against. A key that cannot be resolved is
    /// skipped, so this can under-report; it gates a refusal and never a permission.
    /// Write-gated because `policy` is.
    #[cfg(feature = "write")]
    pub(crate) fn installed_debt_positions(
        &self,
    ) -> (
        Vec<crate::policy::profile::InstalledDebtPosition>,
        Vec<UnclassifiableInstalled>,
    ) {
        let settings = self.settings();
        let installed = match self.installed_index(&settings) {
            Ok(installed) => installed,
            Err(e) => {
                return (
                    Vec::new(),
                    vec![UnclassifiableInstalled {
                        package_id: "unknown".into(),
                        position_id: "unknown".into(),
                        instruction_key: "unknown".into(),
                        error: format!("Installed inventory unavailable: {e}"),
                    }],
                );
            }
        };
        if installed.is_empty() {
            return (Vec::new(), Vec::new());
        }
        // The pinned ref, through the same accessor compose and audit use.
        let Ok((dir, _ref)) = self.staged_integrations() else {
            return (Vec::new(), Vec::new());
        };
        let mut out = Vec::new();
        let mut unclassifiable = Vec::new();
        for (machine, pkg) in installed {
            let Some(cfg) = settings.machines.get(&machine) else {
                continue;
            };
            let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
                continue;
            };
            let Some(section) = pkg.manifest.chain_section(chain_id) else {
                continue;
            };
            for p in &section.positions {
                match crate::compose::package_template_declares_debt(
                    &settings.state_dir(),
                    &dir,
                    &crate::compose::configured_source(&settings),
                    &pkg.manifest,
                    &p.instruction_key,
                ) {
                    Ok(true) => out.push(crate::policy::profile::InstalledDebtPosition {
                        package_id: pkg.package_id.clone(),
                        position_id: p.position_id.clone(),
                        instruction_key: p.instruction_key.clone(),
                    }),
                    Ok(false) => {}
                    // Not collapsed to "not debt": reported to the caller, whose move depends on what the user said
                    // (a silent profile cannot be derived over this; an explicit answer proposes unimpeded).
                    Err(e) => unclassifiable.push(UnclassifiableInstalled {
                        package_id: pkg.package_id.clone(),
                        position_id: p.position_id.clone(),
                        instruction_key: p.instruction_key.clone(),
                        error: e.to_string(),
                    }),
                }
            }
        }
        out.sort_by(|a, b| a.position_id.cmp(&b.position_id));
        out.dedup();
        (out, unclassifiable)
    }

    /// Complete inventory or an explicit scoped error; missing registry evidence cannot be read as an empty installation list.
    fn installed_index(
        &self,
        settings: &Settings,
    ) -> Result<Vec<(String, crate::packages::registry::InstalledPackage)>, McpError> {
        let mut installed = Vec::new();
        for (machine, cfg) in &settings.machines {
            let packages = self.inner.packages.list(machine).map_err(|_| McpError::internal_error(
                "Installed package inventory is unavailable; retry after repairing the registry",
                Some(serde_json::json!({"code":"installed_inventory_unavailable", "safe":machine,
                    "chain":cfg.chain, "safe_address":cfg.safe, "retryable":true})),
            ))?;
            installed.extend(packages.into_iter().map(|p| (machine.clone(), p)));
        }
        Ok(installed)
    }

    /// Rebuild the provenance map after a registry change.
    fn rebuild_provenance(&self) {
        let settings = self.settings();
        let libraries = self.libraries();
        *self.inner.provenance.write().unwrap() =
            build_provenance(&settings, &libraries, &self.inner.packages);
    }

    /// Another Orbit process (the CLI, or the acting server while this one observes) may have
    /// activated a root and rewritten the config. Reload only when the Safes on disk differ from
    /// the loaded ones. No file reloads nothing; an invalid file reloads nothing and is reported
    /// as `invalid_kept_previous`.
    pub(crate) async fn refresh_if_config_changed_on_disk(&self) -> Option<serde_json::Value> {
        let loaded = self.settings();
        let path = loaded.config_path();
        if !path.exists() {
            return None;
        }
        let on_disk = if loaded.machines.is_empty() {
            Settings::load_allowing_no_safes_from(&path)
        } else {
            Settings::load_from(&path)
        };
        let on_disk = match on_disk {
            Ok(s) => s,
            Err(_) => {
                return Some(serde_json::json!({
                    "config": "invalid_kept_previous",
                    "error": crate::settings::describe_load_failure(
                        &path,
                        !loaded.machines.is_empty(),
                    ),
                }));
            }
        };
        if serde_json::to_value(&on_disk.machines).ok()
            == serde_json::to_value(&loaded.machines).ok()
        {
            return None;
        }
        Some(self.apply_refresh().await)
    }

    /// Reload config + rootfiles from disk and swap them into the shared state. Atomic: any
    /// validation/rootfile/pin failure keeps the previous state entirely. Returns a machine-readable report.
    pub(crate) async fn apply_refresh(&self) -> serde_json::Value {
        self.apply_refresh_from(config_watch::RefreshSource::Call)
            .await
    }

    /// `apply_refresh`, one at a time (`Inner.reload`), so the end state is always one file's
    /// settings, providers and pipeline together.
    pub(crate) async fn apply_refresh_from(
        &self,
        source: config_watch::RefreshSource,
    ) -> serde_json::Value {
        let _reload = self.inner.reload.lock().await;
        // The digest of the file this attempt reads, taken first, so a failed attempt is not retried by the watcher until the file changes.
        let attempted = std::fs::read(self.settings().config_path())
            .ok()
            .map(|b| crate::settings::config_digest(&b));
        let report = self.apply_refresh_inner().await;
        if report["config"] == "invalid_kept_previous" {
            // One line per failed reload, never the source text (the error is already reduced to line, column and message).
            let error = report["error"].as_str().unwrap_or_default();
            match source {
                config_watch::RefreshSource::Call => tracing::warn!(
                    error = %error,
                    "refresh_state: new config invalid; keeping previous"
                ),
                config_watch::RefreshSource::Watcher => tracing::warn!(
                    error = %error,
                    "config watcher: config.toml changed on disk, but the new config invalid; \
                     keeping previous"
                ),
            }
        }
        self.record_reload_result(attempted, &report);
        report
    }

    async fn apply_refresh_inner(&self) -> serde_json::Value {
        let old = self.settings();
        // This Service's config file (the one it was loaded from), never the process-global default.
        let loaded = if old.machines.is_empty() {
            Settings::load_allowing_no_safes_from(&old.config_path())
        } else {
            Settings::load_from(&old.config_path())
        };
        let mut fresh = match loaded {
            Ok(s) => s,
            // Where and what kind, never the parser's message.
            Err(_) => {
                return serde_json::json!({
                    "config": "invalid_kept_previous",
                    "error": crate::settings::describe_load_failure(
                        &old.config_path(),
                        !old.machines.is_empty(),
                    ),
                });
            }
        };

        // A service-owned state directory is not a TOML field; reload must not fall back to process-global state.
        fresh.state_dir = old.state_dir.clone();
        // Nor is a `--dev` start: it stays on across reloads.
        fresh.forced_dev_mode = old.forced_dev_mode;
        if fresh.forced_dev_mode {
            fresh.mcp.dev_mode = true;
        }
        // A network with a Safe keeps its approved connection list; a different list in the file is
        // only reported (network names, never a URL).
        let connections_not_used = crate::connections_approved::enforce(&mut fresh, Some(&old));

        // Section diff (coarse, by serialized value) + restart-only sections.
        let mut changed: Vec<String> = Vec::new();
        let mut requires_restart: Vec<String> = Vec::new();
        let cmp = |a: &serde_json::Value, b: &serde_json::Value| a != b;
        let oldv = serde_json::to_value(&old).unwrap_or_default();
        let newv = serde_json::to_value(&fresh).unwrap_or_default();

        // Every section, discovered from the serialized config rather than a hardcoded list, so a
        // section is never reported unchanged without having been compared.
        //
        // Sections that cannot be swapped in place are named explicitly below. `owner` and `tenderly`
        // are restart-only: the owner endpoint is a bound listener and the Tenderly client is
        // constructed once at startup.
        use config_watch::RESTART_ONLY;
        let mut sections: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for v in [&oldv, &newv] {
            if let Some(map) = v.as_object() {
                sections.extend(map.keys().cloned());
            }
        }
        for section in sections {
            if !cmp(&oldv[&section], &newv[&section]) {
                continue;
            }
            changed.push(section.clone());
            if RESTART_ONLY.contains(&section.as_str()) {
                requires_restart.push(section);
            }
        }
        // Rebuild the signer when `[signer]` changed, or when the last try to build it failed: the file
        // reads the same then. A failure leaves the previous signer in place and says so. Gated, with its
        // binding, because the read-only build has no wallet types.
        #[cfg(feature = "write")]
        let mut signer_report = serde_json::Value::Null;
        #[cfg(not(feature = "write"))]
        let signer_report = serde_json::Value::Null;
        #[cfg(feature = "write")]
        let signer_changed = changed.iter().any(|c| c == "signer");
        #[cfg(feature = "write")]
        if signer_changed
            || self
                .inner
                .signer_not_built
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            match build_wallet(&fresh.signer, fresh.mcp.dev_mode).await {
                Ok(w) => {
                    let operator_address = w.as_ref().and_then(|w| {
                        <EthereumWallet as alloy::network::NetworkWallet<
                            alloy::network::Ethereum,
                        >>::default_signer_address(w)
                        .into()
                    });
                    let info = describe_signer(&fresh.signer);
                    let built = w.is_some();
                    self.inner
                        .signer_not_built
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    *self.inner.signer.write().unwrap() = SignerState {
                        info,
                        wallet: w,
                        operator_address,
                    };
                    tracing::info!(
                        operator = ?operator_address,
                        "signer reloaded without a restart"
                    );
                    signer_report = serde_json::json!({
                        "reloaded": true,
                        "wallet_built": built,
                        "operator_address": operator_address.map(|a| format!("{a:?}")),
                    });
                }
                Err(e) => {
                    tracing::warn!(error = %e, "new signer did not build; keeping the previous one");
                    self.inner
                        .signer_not_built
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    let kept = if self.signer_operator().is_some() {
                        "the previous signer is still in place"
                    } else {
                        "no signer is in place"
                    };
                    signer_report = serde_json::json!({
                        "reloaded": false,
                        "kept": kept,
                        "error": e.to_string(),
                        // Not this reload's change: the signer couldn't be built before it either.
                        "tried_again": !signer_changed,
                    });
                }
            }
        }

        if oldv["mcp"]["position_index_db"] != newv["mcp"]["position_index_db"]
            || oldv["mcp"]["audit_log"] != newv["mcp"]["audit_log"]
        {
            requires_restart.push("mcp.position_index_db / mcp.audit_log".into());
        }

        // Rootfiles: reload every machine's library with the pin re-checked.
        // Any failure aborts the whole refresh (same semantics as startup).
        let mut new_libraries = BTreeMap::new();
        let mut machine_report = serde_json::Map::new();
        let mut new_unrooted: BTreeMap<String, String> = BTreeMap::new();
        for (name, m) in &fresh.machines {
            // No rootfile is a state, not a failure: it must survive the half-configured moment after `compose_root`.
            let Some(src) = &m.rootfile else {
                new_unrooted.insert(
                    name.clone(),
                    "no `rootfile` configured for this safe".to_string(),
                );
                new_libraries.insert(name.clone(), InstructionLibrary::empty("none (unrooted)"));
                // init's zero placeholder is not an unrooted Safe: no Safe exists yet, so there is nothing to root.
                if crate::onboard::context::is_placeholder(m) {
                    machine_report.insert(
                        name.clone(),
                        serde_json::json!({
                            "safe_address": serde_json::Value::Null,
                            "note": crate::onboard::context::NO_SAFE_YET,
                        }),
                    );
                    continue;
                }
                machine_report.insert(
                    name.clone(),
                    serde_json::json!({
                        "rootfile": "none — this safe is UNROOTED. install_package starter-kit + \
                                     basic-ops → compose_root (no mandate), then have the owner \
                                     sign setAllowedInstrRoot and point [safes.<name>].rootfile \
                                     at the composed file. A paid yield root is check_now after \
                                     the USDC approval (skip re-approve if already on-chain), \
                                     then install_package the paid package, \
                                     then propose_global_mandate, then compose_root those \
                                     positions."
                    }),
                );
                continue;
            };
            // A rootfile that is configured but broken still aborts the whole refresh, keeping a
            // currently-working root in force.
            let lib = match InstructionLibrary::load(src).await {
                Ok(l) => l,
                Err(e) => {
                    return serde_json::json!({
                        "config": "invalid_kept_previous",
                        "error": format!("machine `{name}`: rootfile reload failed: {e}"),
                        "changed_detected": changed,
                    });
                }
            };
            let computed = format!("{:?}", lib.root());
            if let Some(pin) = &m.rootfile_pin
                && !pin.eq_ignore_ascii_case(&computed)
            {
                return serde_json::json!({
                    "config": "invalid_kept_previous",
                    "error": format!(
                        "machine `{name}`: rootfile computes root {computed} but rootfile_pin says {pin} — refresh refused"
                    ),
                    "changed_detected": changed,
                });
            }
            let old_root = self
                .libraries()
                .get(name)
                .map(|l| format!("{:?}", l.root()));
            machine_report.insert(
                name.clone(),
                serde_json::json!({
                    "rootfile": if old_root.as_deref() == Some(computed.as_str()) {
                        "unchanged".to_string()
                    } else {
                        format!("reloaded (root {} -> {})", old_root.unwrap_or_else(|| "none".into()), computed)
                    },
                }),
            );
            new_libraries.insert(name.clone(), lib);
        }

        let new_providers = if oldv["rpc_urls"] == newv["rpc_urls"]
            && oldv["dev_rpc_urls"] == newv["dev_rpc_urls"]
        {
            self.inner.providers.read().unwrap().clone()
        } else {
            match Providers::from_settings(&fresh).await {
                Ok(p) => p,
                Err(e) => {
                    return serde_json::json!({
                        "config": "invalid_kept_previous",
                        "error": provider_rebuild_failed(&e),
                        "changed_detected": changed,
                    });
                }
            }
        };

        // The makinaX tools read the same config: rebuilt from it before anything is swapped.
        let new_makinax = makinax_surface::build(&fresh).await;

        // A name that stands for another wallet now starts a history of its own, before anything
        // reads it under the new settings.
        self.inner
            .indexer
            .lock()
            .unwrap()
            .settle_wallet_histories(&fresh);

        // Swap the shared state. Restart-only sections keep their old values in force; the swapped
        // settings still carry the new file contents so the report shows what a restart would apply.
        let new_libraries = Arc::new(new_libraries);
        // A changed `[rpc_pacing]` applies even when the connections are the same.
        crate::chain::pacing::apply_settings(&fresh);
        *self.inner.settings.write().unwrap() = fresh.clone();
        // The reload is committed under `inner.reload`; `fresh` validated at load, so its sources resolve.
        if let Err(e) = fresh.commit_module_sources() {
            tracing::warn!(error = %e, "module sources did not resolve on reload");
        }
        *self.inner.providers.write().unwrap() = new_providers.clone();
        *self.inner.libraries.write().unwrap() = new_libraries.clone();
        *self.inner.unrooted.write().unwrap() = new_unrooted;
        *self.inner.makinax.write().unwrap() = new_makinax;
        if connections_not_used != Default::default() {
            tracing::warn!(
                chains = ?connections_not_used.not_used,
                record_changed = connections_not_used.record_changed,
                "connection settings changed outside the approved route were not used"
            );
        }
        *self.inner.connections_not_used.write().unwrap() = connections_not_used.clone();
        // Keep a selected Safe when it still exists; replace a removed starter context.
        {
            let mut context = self.inner.context.lock().unwrap();
            if context.default_machine.as_ref().is_none_or(|name| {
                fresh.machines.get(name).is_none_or(|m| {
                    // Never a connected Safe that can't be used, once another is the default.
                    !m.safe.is_zero()
                        && fresh.default_machine().is_some()
                        && !crate::onboard::setup_scope::counts_as_set_up(&fresh, m)
                })
            }) {
                context.default_machine = fresh.default_machine().map(str::to_string);
            }
        }
        // Provenance follows config + rootfiles + the installed registry.
        *self.inner.provenance.write().unwrap() =
            build_provenance(&fresh, &new_libraries, &self.inner.packages);
        self.prune_retired_packages().await;
        #[cfg(feature = "write")]
        {
            let signer = self.signer_state();
            let mut ctx = self.inner.pipeline.write().unwrap();
            ctx.settings = fresh.clone();
            ctx.providers = new_providers.clone();
            ctx.libraries = new_libraries.clone();
            ctx.wallet = signer.wallet;
            ctx.operator = signer.operator_address;
            // The mandate registry governs the fleet the config names, so it is rebuilt when a `[safes.*]`
            // block is added, renamed or removed. Registry state is disk-backed, so this is a re-read; the
            // floor is reconciled from the proposal history exactly as at boot.
            let mut fleet_now: Vec<String> = fresh.machines.keys().cloned().collect();
            fleet_now.sort();
            if ctx.mandates.configured_safes() != fleet_now.as_slice() {
                let rebuilt = Arc::new(MandateRegistry::new(&fresh));
                match crate::owner::proposal_records::floor_bodies(
                    &self.inner.indexer.lock().unwrap(),
                    crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY,
                    rebuilt.global_mandate_path(),
                ) {
                    Ok(bodies) => rebuilt.reconcile_global_floor(&bodies),
                    Err(e) => tracing::warn!(
                        error = %e,
                        "refresh_state: could not read the activated G1 proposal history; the \
                         version floor is whatever was recorded on disk"
                    ),
                }
                tracing::info!(
                    before = ?ctx.mandates.configured_safes(),
                    after = ?fleet_now,
                    "refresh_state: the fleet changed — mandate registry rebuilt"
                );
                ctx.mandates = rebuilt;
            } else {
                // Same names, but a rootfile linked since changes what counts toward coverage.
                // The setup record itself is read live.
                ctx.mandates.refresh_coverage(&fresh);
            }
            // A Safe signed before it existed that config now names at its signed identity is recorded here, where it lands.
            ctx.mandates.record_landed_predicted(&fresh);
            let scoped = crate::feed::ScopedFeedSources::new(
                self.inner.feed.clone(),
                self.inner.provenance.clone(),
            );
            ctx.staleness = Arc::new(scoped.clone());
            let any_feed = curator_records_present(&fresh, &self.inner.packages);
            if any_feed {
                ctx.severity = Arc::new(scoped);
            }
        }

        if changed.iter().any(|c| c == "packages" || c == "safes") {
            self.stop_feed_pollers();
            if self.should_run_feed_pollers() {
                self.start_feed_pollers();
            }
        }

        // Best-effort on-chain swapper verification: report what each configured swapper id is registered to right now, per machine.
        for (name, m) in &fresh.machines {
            let mut swappers = serde_json::Map::new();
            for (adapter, id) in &m.swappers {
                let entry = match new_providers.get(&m.chain) {
                    Ok(provider) => {
                        let module = IMakinaXModule::new(m.module, provider);
                        match module.getSwapperTargets(*id).call().await {
                            Ok(t) => serde_json::json!({
                                "swapper_id": id,
                                "approval_target": format!("{:?}", t.approvalTarget),
                                "execution_target": format!("{:?}", t.executionTarget),
                            }),
                            Err(e) => serde_json::json!({
                                "swapper_id": id,
                                "onchain_read": format!("unverifiable: {e}"),
                            }),
                        }
                    }
                    Err(e) => {
                        serde_json::json!({ "swapper_id": id, "onchain_read": format!("unverifiable: {e}") })
                    }
                };
                swappers.insert(adapter.clone(), entry);
            }
            if let Some(serde_json::Value::Object(rep)) = machine_report.get_mut(name)
                && !swappers.is_empty()
            {
                rep.insert("swappers".into(), serde_json::Value::Object(swappers));
            }
        }

        let divergence = crate::settings::divergence_warning();
        let mut report = serde_json::json!({
            "config": if changed.is_empty() { "unchanged" } else { "reloaded" },
            "changed": changed,
            "requires_restart": requires_restart,
            "signer": signer_report,
            "safes": machine_report,
            "divergence_warning": divergence,
        });
        if let Some(warning) = crate::connections_approved::report(&connections_not_used) {
            report["connections_not_used"] = warning;
        }
        report
    }

    /// `health_check.connections_not_used`: the networks whose file connection list was not used at
    /// the last load, with the plain sentence and next step for the agent. `None` when there are none.
    pub(crate) fn connections_not_used(&self) -> Option<serde_json::Value> {
        crate::connections_approved::report(&self.inner.connections_not_used.read().unwrap())
    }

    /// Start the owner confirmation endpoint (write builds). Call once.
    #[cfg(feature = "write")]
    pub async fn spawn_owner_endpoint(&self) -> crate::Result<Option<u16>> {
        self.spawn_owner_endpoint_as(Some(crate::single_instance::HolderKind::McpHost))
            .await
    }

    /// As above, recording which kind of process is serving (`owner-serve` passes its own kind).
    #[cfg(feature = "write")]
    pub async fn spawn_owner_endpoint_as(
        &self,
        kind: Option<crate::single_instance::HolderKind>,
    ) -> crate::Result<Option<u16>> {
        let settings = self.settings();
        let state_dir = settings.state_dir();
        let owner = settings.owner;
        if !owner.enabled {
            return Ok(None);
        }
        // The endpoint has its own lock, so an MCP host and `orbit-mcp owner-serve` cannot both serve
        // approval rails over one set of pending approvals. It is distinct from the acting lock:
        // serving a page and acting on a chain are different exclusivities.
        let endpoint = crate::single_instance::acquire_endpoint(&state_dir, kind);
        if let crate::single_instance::Role::Observing { holder_pid, .. } = endpoint {
            let kind = crate::single_instance::endpoint_holder_kind(&state_dir);
            let why = crate::single_instance::endpoint_refusal_line(kind, holder_pid);
            *self.inner.owner_endpoint_failure.write().unwrap() = Some(why.clone());
            tracing::info!(holder_pid, "owner endpoint not started: {why}");
            return Ok(None);
        }
        // The whole Service, not just the pipeline: the console routes call the same `#[tool]` methods this Service serves over MCP.
        let port =
            crate::owner::spawn(crate::owner::Substrate::Orbit(self.clone()), owner.port).await?;
        // Held for this process's life: dropping the guard would free the lock while the endpoint is still bound.
        std::mem::forget(endpoint);
        Ok(Some(port))
    }

    /// Start the background snapshot poller. Call once, after construction.
    pub fn spawn_poller(&self) {
        // The acting process's six-hourly renewal check.
        #[cfg(feature = "write")]
        self.spawn_renewal_watch();
        // Checkouts that ran, read again until settled.
        #[cfg(feature = "write")]
        self.spawn_checkout_settle_watch();
        // Gas sent to another network, marked as finished once it is.
        #[cfg(feature = "write")]
        self.spawn_gas_route_finish_watch();
        // One Hyperliquid Core reading an hour per HyperEVM wallet, for `get_history`.
        self.spawn_core_history_watch();
        // A stop-loss given with a perp order, placed after the order fills.
        #[cfg(feature = "write")]
        self.spawn_perp_stop_watch(crate::single_instance::HolderKind::McpHost);
        // Protection that ran here and stopped, for example when this computer restarted.
        #[cfg(feature = "write")]
        self.start_saved_protection();
        // Protection the owner approved whose payment arrived after its request had ended.
        #[cfg(feature = "write")]
        self.spawn_approved_start_watch();
        // Paired browsers' pauses and inboxes are looked after from the start, not only from the
        // first agent call (nothing starts while no browser is paired).
        #[cfg(feature = "write")]
        self.portal_start_loop();
        crate::portfolio::poller::spawn(
            self.inner.settings.clone(),
            self.inner.providers.clone(),
            self.inner.libraries.clone(),
            self.inner.indexer.clone(),
            self.inner.poll_status.clone(),
            // The signer cell itself, read on every poll, so a keystore created or unlocked after start is
            // used from the next poll on. The wallet is for the CCTP claim leg only; with no signer a burn
            // is detected and escalated but never claimed automatically.
            self.live_signer(),
            #[cfg(feature = "write")]
            Some(self.inner.pipeline.clone()),
        );
    }

    /// Brings back protection that ran here and stopped, in the background.
    #[cfg(feature = "write")]
    pub fn start_saved_protection(&self) {
        #[cfg(unix)]
        crate::watchdog_autostart::at_orbit_start(self.settings().state_dir());
        // A restart whose old process stopped late, or that Orbit's own end cut short.
        self.spawn_restart_watch();
    }

    /// The signer as the background poller reads it: live, from the same cell `health_check` and `refresh_state` use.
    pub(crate) fn live_signer(&self) -> crate::portfolio::poller::LiveSigner {
        #[cfg(feature = "write")]
        {
            let operator = self.inner.signer.clone();
            let wallet = self.inner.signer.clone();
            crate::portfolio::poller::LiveSigner::new(
                move || operator.read().unwrap().operator_address,
                move || wallet.read().unwrap().wallet.clone(),
            )
        }
        #[cfg(not(feature = "write"))]
        {
            crate::portfolio::poller::LiveSigner::none()
        }
    }

    /// The signer-derived operator address, when this build has one.
    fn signer_operator(&self) -> Option<Address> {
        #[cfg(feature = "write")]
        {
            self.signer_state().operator_address
        }
        #[cfg(not(feature = "write"))]
        {
            None
        }
    }

    /// Resolve the target machine and how it was chosen; every machine-scoped tool result echoes
    /// both (`machine`, `machine_source`) so a defaulted machine is always visible.
    pub(crate) fn resolve_machine(
        &self,
        requested: Option<String>,
    ) -> Result<(String, &'static str), McpError> {
        if let Some(name) = requested {
            return Ok((name, "explicit"));
        }
        self.inner
            .context
            .lock()
            .unwrap()
            .default_machine
            .clone()
            .map(|m| (m, "default_context"))
            .ok_or_else(|| {
                McpError::invalid_params(
                    "no safe specified and no default context set; pass `safe` (the arg is `safe`, not `machine`) or call set_context",
                    None,
                )
            })
    }

    /// Resolve the target safe for an execution-bearing tool, refusing per safe with the reason
    /// and the remedy. The gate is per call because the router is built once and never rebuilt;
    /// the bootstrap narrowing is only a discovery aid.
    #[cfg(feature = "write")]
    pub(crate) fn resolve_machine_rooted(
        &self,
        requested: Option<String>,
        action: &str,
    ) -> Result<(String, &'static str), McpError> {
        let (machine, source) = self.resolve_machine(requested)?;
        if let Some(reason) = self.unrooted_reason(&machine) {
            return Err(McpError::invalid_params(
                format!(
                    "REFUSED for safe `{machine}`: {action} needs an instruction root, and this \
                     safe has none ({reason}). This is a property of THIS safe — another safe on \
                     this server may well be rooted, and that says nothing about this one. \
                     Remedy: install_package starter-kit + basic-ops → compose_root (no mandate) → \
                     the Safe OWNER signs setAllowedInstrRoot → point [safes.{machine}].rootfile \
                     at the composed file → refresh_state. A paid yield root is check_now after \
                     the USDC approval (skip re-approve if already on-chain), then \
                     install_package the paid package, then \
                     propose_global_mandate, then compose_root those positions (venue compose \
                     refuses until a mandate is drafted). (Swaps are the exception: they need no \
                     root — get_swap_quote, then simulate and execute with its quote_id.)"
                ),
                None,
            ));
        }
        Ok((machine, source))
    }

    /// The root gate for the two write-pipeline tools, with the swap exemption.
    ///
    /// The module executes swaps without consulting `allowedInstrRoot`, so a swap is exempt from
    /// the root gate. "Is this a swap" is answered by Orbit's own quote, never the caller-supplied
    /// `call.kind`: the exemption is reached only through a `quote_id` that resolves in this
    /// machine's store. A stale-but-known quote is accepted here because `resolve_call` re-quotes
    /// staleness. Dev-mode raw-order swaps (no `quote_id`) stay behind the root gate. Mandate
    /// governance is unaffected: policy evaluation runs regardless of root.
    #[cfg(feature = "write")]
    pub(crate) fn resolve_machine_rooted_or_quoted_swap(
        &self,
        requested: Option<String>,
        call: &crate::writes::CallSpec,
        action: &str,
    ) -> Result<(String, &'static str), McpError> {
        let (machine, source) = self.resolve_machine(requested)?;
        if self.unrooted_reason(&machine).is_none() {
            return Ok((machine, source));
        }
        if let crate::writes::CallSpec::Swap {
            quote_id: Some(id), ..
        } = call
            && self
                .pipeline()
                .quotes
                .get_even_if_stale(id, &machine)
                .is_ok()
        {
            return Ok((machine, source));
        }
        // Everything else (a swap with no quote, an unknown quote, or a quote minted for another safe) keeps the root refusal.
        self.resolve_machine_rooted(Some(machine), action)
    }

    /// Serialize a tool response and stamp the safe it describes onto it. Outputs carry both
    /// `machine`/`machine_source` (legacy) and `safe`/`safe_source` (canonical).
    ///
    /// A serialization failure is never a null result: the fallback shape has no `result` key,
    /// an `error` code, and the serde message naming the field kind that failed.
    pub(crate) fn stamped<T: Serialize>(v: &T, machine: &str, source: &str) -> String {
        let mut val = match serde_json::to_value(v) {
            Ok(val) => val,
            Err(e) => {
                return serde_json::json!({
                    "safe": machine,
                    "safe_source": source,
                    "error": "response_not_serializable",
                    "detail": format!(
                        "this tool built its answer but could not encode it as JSON: {e}. This is an \
                         Orbit defect, not a problem with the safe or the action — nothing was read \
                         wrong and nothing was sent. Report it with the tool name."
                    ),
                })
                .to_string();
            }
        };
        match val {
            serde_json::Value::Object(ref mut map) => {
                map.insert("safe".into(), machine.into());
                map.insert("safe_source".into(), source.into());
                serde_json::to_string(&val).unwrap_or_default()
            }
            other => serde_json::json!({
                "safe": machine,
                "safe_source": source,
                "result": other,
            })
            .to_string(),
        }
    }

    /// Owned snapshot of one machine's config (no borrow may outlive the settings lock).
    pub(crate) fn machine_cfg(
        &self,
        name: &str,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        let settings = self.settings();
        settings.machines.get(name).cloned().ok_or_else(|| {
            unknown_wallet_refusal(
                name,
                settings
                    .machines
                    .iter()
                    .map(|(safe, cfg)| (safe.as_str(), cfg.chain.as_str())),
            )
        })
    }

    /// Snapshot of the library map with a presence check for `name`; borrow the entry from the returned Arc.
    pub(crate) fn library_map(
        &self,
        name: &str,
    ) -> Result<Arc<BTreeMap<String, InstructionLibrary>>, McpError> {
        let libs = self.libraries();
        if !libs.contains_key(name) {
            return Err(McpError::invalid_params(
                format!("no library loaded for `{}`", name),
                None,
            ));
        }
        Ok(libs)
    }

    /// Unknown-action refusals name the machine's rootfile and point at list_actions, with structured fields alongside the prose.
    pub(crate) fn unknown_action_error(&self, machine: &str, action: &str) -> McpError {
        let rootfile = self
            .machine_cfg(machine)
            .map(|m| crate::settings::describe_rootfile(m.rootfile.as_ref()))
            .unwrap_or_else(|_| "unknown".into());
        let libraries = self.libraries();
        let similar = libraries.get(machine).map_or_else(Vec::new, |library| {
            similar_actions::similar(action, library.iter().map(|a| a.qualified_name.as_str()))
        });
        let close = if similar.is_empty() {
            String::new()
        } else {
            format!(
                " Similar names in it: {}. Orbit didn't choose one: read what it does in \
                 list_actions before you use it.",
                similar
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        McpError::invalid_params(
            format!(
                "unknown action `{action}`: not in machine `{machine}`'s rootfile ({rootfile}) — \
                 the merkle whitelist is absolute; nothing outside it can be built, simulated, or \
                 executed. Call list_actions (machine = `{machine}`) for the exact catalog.{close}"
            ),
            Some(serde_json::json!({
                "code": "unknown_action",
                "action": action,
                "safe": machine,
                "similar_actions": similar,
                "rootfile": rootfile,
                "remediation": "call list_actions for the catalog of whitelisted actions",
            })),
        )
    }

    /// Serve one machine's portfolio: the saved reading while it is current, a live read when
    /// `fresh`, when it is stale or when none exists yet. A failed live read with a saved reading
    /// degrades to that reading plus a warning.
    async fn portfolio_for(
        &self,
        machine: &str,
        fresh: bool,
    ) -> Result<crate::portfolio::PortfolioDoc, McpError> {
        self.portfolio_for_with(machine, fresh, &[]).await
    }

    /// The tools' read: `fresh=true` reads the chain now; otherwise a saved reading past
    /// [`crate::portfolio::stale_after_s`] is read again.
    async fn portfolio_for_with(
        &self,
        machine: &str,
        fresh: bool,
        extra_tokens: &[alloy::primitives::Address],
    ) -> Result<crate::portfolio::PortfolioDoc, McpError> {
        let freshness = if fresh {
            crate::portfolio::Freshness::Live
        } else {
            crate::portfolio::Freshness::ReReadIfStale
        };
        self.portfolio_read(machine, freshness, extra_tokens).await
    }

    /// Serve one machine's portfolio at the given [`crate::portfolio::Freshness`]. A failed live
    /// read with a saved reading serves that reading with the saved-balances warning; with none it is an error.
    pub(crate) async fn portfolio_read(
        &self,
        machine: &str,
        freshness: crate::portfolio::Freshness,
        extra_tokens: &[alloy::primitives::Address],
    ) -> Result<crate::portfolio::PortfolioDoc, McpError> {
        self.portfolio_read_capped(machine, freshness, extra_tokens, None)
            .await
    }

    /// [`Self::portfolio_read`], answering within `cap`. The inline re-read gets `cap` less
    /// [`read_tail`]; the chain reads after it get what is left. Running out is a failed read:
    /// the saved reading is served with its warning, or the read fails in plain words.
    pub(crate) async fn portfolio_read_capped(
        &self,
        machine: &str,
        freshness: crate::portfolio::Freshness,
        extra_tokens: &[alloy::primitives::Address],
        cap: Option<std::time::Duration>,
    ) -> Result<crate::portfolio::PortfolioDoc, McpError> {
        let ends = cap.map(|c| std::time::Instant::now() + c);
        let left = || ends.map(|e| e.saturating_duration_since(std::time::Instant::now()));
        let cfg = self.machine_cfg(machine)?;
        let libs = self.library_map(machine)?;
        let lib = &libs[machine];
        let interval = self.settings().mcp.poll_interval_s;

        let mut cached = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .latest_snapshot(machine)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let asked_ms = chrono::Utc::now().timestamp_millis();
        let asked_at = asked_ms.div_euclid(1_000);
        // Readings are taken when asked for, so an ordinary ask reads again once the saved one is
        // older than the background cadence.
        let window = crate::portfolio::on_demand_window_s(
            &self.inner.indexer.lock().unwrap(),
            &self.settings().mcp,
        );

        // Graceful degradation: an RPC failure serves the last snapshot with data_age_seconds and a
        // visible warning. Hard-error only when there is no snapshot to fall back to.
        let mut inline_warning: Option<String> = None;
        // The agent's technical note beside it, if any.
        let mut inline_note: Option<String> = None;
        // A transfer that landed after the saved reading makes it stale, so this read re-prices.
        let landed = cached.as_ref().is_some_and(|row| {
            crate::portfolio::reading_misses_a_transfer(&self.inner.indexer, row, &cfg.chain)
        });
        if crate::portfolio::needs_reread(
            cached.as_ref().map(|row| row.ts_unix),
            asked_at,
            interval,
            freshness,
            landed,
            !extra_tokens.is_empty(),
        ) || crate::portfolio::older_than_window(
            cached.as_ref().map(|row| row.ts_unix),
            asked_at,
            window,
            freshness,
        ) {
            /// A reading taken for this ask, or one another ask saved while this one waited.
            enum Got {
                Read(crate::portfolio::PortfolioDoc),
                Shared(crate::indexer::SnapshotRow),
            }
            let providers = self.providers();
            let refreshed = match providers.get(&cfg.chain) {
                Ok(provider) => {
                    let gate = crate::portfolio::read_gate(machine);
                    // An implicit re-read with a saved reading to fall back on is bounded like a background poll.
                    crate::portfolio::reread_within(
                        crate::portfolio::reread_deadline(freshness, cached.is_some())
                            .map(|d| left().map_or(d, |l| d.min(l.saturating_sub(read_tail(l))))),
                        async {
                            // One reading at a time per Safe; asks that arrive while one runs share it.
                            let _turn = gate.lock().await;
                            let saved = self
                                .inner
                                .indexer
                                .lock()
                                .unwrap()
                                .latest_snapshot(machine)
                                .ok()
                                .flatten();
                            // Shared only when that reading started after this ask, never for a live ask or one after a landed write or transfer.
                            if crate::portfolio::shares_reading(
                                &crate::portfolio::ShareAsk {
                                    asked_ms,
                                    freshness,
                                    landed,
                                    landed_block: None,
                                    extra_tokens: !extra_tokens.is_empty(),
                                },
                                crate::portfolio::last_reading_start(machine),
                                saved.as_ref().map(|r| r.block),
                            ) && let Some(row) = saved
                            {
                                return Ok(Got::Shared(row));
                            }
                            crate::portfolio::refresh_snapshot_with_event_chunk(
                                machine,
                                &cfg,
                                lib,
                                provider,
                                providers.endpoints(&cfg.chain).unwrap_or(&[]),
                                cfg.read_operator(self.signer_operator()),
                                &self.inner.indexer,
                                interval,
                                extra_tokens,
                                self.settings().mcp.event_chunk_size,
                            )
                            .await
                            .map(Got::Read)
                        },
                    )
                    .await
                }
                Err(e) => Err(e.into()),
            };
            match refreshed {
                Ok(Got::Shared(row)) => cached = Some(row),
                Ok(Got::Read(mut doc)) => {
                    crate::portfolio::poller::note_reading(
                        &self.inner.poll_status,
                        machine,
                        chrono::Utc::now().timestamp(),
                        None,
                    );
                    self.attach_policy_block(machine, &cfg, &mut doc, left())
                        .await;
                    self.attach_package_display(machine, &mut doc, true, ends)
                        .await;
                    return Ok(doc);
                }
                Err(e) => {
                    // A module still waiting for the owner's setup batch has nothing to read yet: "not yet",
                    // typed, never a connection failure. Within what is left of the cap; cut off, it is not "not yet".
                    if cached.is_none()
                        && let Ok(provider) = self.providers().get(&cfg.chain)
                        && within(
                            left(),
                            crate::onboard::quick_setup::module_pending_in_owner_batch(
                                provider,
                                &self.settings().state_dir(),
                                &cfg.chain,
                                cfg.safe,
                                cfg.module,
                                None,
                            ),
                            false,
                        )
                        .await
                    {
                        crate::portfolio::clear_refresh_failure(machine);
                        return Err(McpError::invalid_request(
                            MODULE_PENDING_SENTENCE,
                            Some(serde_json::json!({
                                "code": crate::onboard::quick_setup::MODULE_PENDING_CODE,
                            })),
                        ));
                    }
                    crate::portfolio::poller::note_reading(
                        &self.inner.poll_status,
                        machine,
                        chrono::Utc::now().timestamp(),
                        Some(matches!(e, crate::Error::Rpc(_))),
                    );
                    // A read cut short by its time limit never reached the recorder inside the refresh; remember it here.
                    crate::portfolio::note_refresh_failure(
                        machine,
                        crate::portfolio::refresh_failure_words(&e),
                    );
                    // Progress saved this run and what is left, or a connection that can't read past activity.
                    match crate::portfolio::fresh_read_failure(
                        machine,
                        &e,
                        crate::portfolio::catch_up_progress_this_run(&self.inner.indexer, machine),
                        cached.as_ref().map(|r| r.ts_unix),
                    ) {
                        crate::portfolio::FreshReadFailure::Fail(first) => {
                            return Err(McpError::internal_error(
                                format!(
                                    "{first} (technical: {})",
                                    crate::redact::no_urls(&e.to_string())
                                ),
                                None,
                            ));
                        }
                        crate::portfolio::FreshReadFailure::Warn(w, note) => {
                            tracing::warn!(machine, error = %crate::redact::url(&e.to_string()), "inline refresh failed; serving cached snapshot");
                            inline_warning = Some(w);
                            inline_note = note;
                        }
                    }
                }
            }
        }

        let Some(row) = cached else {
            // Only a saved-only read gets here with nothing saved.
            return Err(McpError::internal_error(
                "This Safe hasn't been read yet; its balances appear after the next reading.",
                None,
            ));
        };
        // Did a live read fail for this answer? Either the inline refresh just failed, or the
        // background poll keeping this snapshot fresh is failing. Only then is readiness not probed.
        let mut live_failed = inline_warning.is_some();
        let mut extra = Vec::new();
        extra.extend(inline_warning);
        extra.extend(inline_note);
        if let Some(st) = self.inner.poll_status.lock().unwrap().get(machine)
            && st.consecutive_failures > 0
        {
            live_failed = true;
            // One saved-balances sentence: the inline read's own already says it.
            if extra.is_empty() {
                extra.push(crate::portfolio::saved_balances_warning(row.ts_unix));
            }
        }
        let mut doc = crate::portfolio::doc_from_snapshot(
            &row,
            &cfg.chain,
            chrono::Utc::now().timestamp(),
            interval,
            &extra,
            &self.inner.indexer,
        );
        self.attach_policy_block(machine, &cfg, &mut doc, left())
            .await;
        // Probe unless a live read failed (see `live_failed`).
        self.attach_package_display(
            machine,
            &mut doc,
            !live_failed && freshness != crate::portfolio::Freshness::Saved,
            ends,
        )
        .await;
        Ok(doc)
    }

    /// `machine`'s saved reading as the owner page names it, or `None` when it has none. Reads no
    /// chain: unlike [`Self::portfolio_read_capped`] it leaves out the policy block, which does.
    #[cfg(feature = "write")]
    pub(crate) async fn saved_portfolio(
        &self,
        machine: &str,
    ) -> Option<crate::portfolio::PortfolioDoc> {
        let cfg = self.machine_cfg(machine).ok()?;
        let row = {
            let store = self.inner.indexer.lock().unwrap_or_else(|p| p.into_inner());
            store.latest_snapshot(machine).ok()??
        };
        let mut doc = crate::portfolio::doc_from_snapshot(
            &row,
            &cfg.chain,
            chrono::Utc::now().timestamp(),
            self.settings().mcp.poll_interval_s,
            &[],
            &self.inner.indexer,
        );
        self.attach_package_display(machine, &mut doc, false, None)
            .await;
        Some(doc)
    }

    /// Package positions are named by their governing curator's label (both builds), and
    /// request-then-collect exits get their `collect` state (write builds). `live`: no live read
    /// failed for this doc, so readiness is probed; `false` for a snapshot served because the live
    /// read failed, where nothing is probed and a recorded withdrawal reads `unknown`. Reads no
    /// chain unless an installed package declares `async_actions`. `until`: the probes end by
    /// then; one cut off reads as "could not run".
    pub(crate) async fn attach_package_display(
        &self,
        machine: &str,
        doc: &mut crate::portfolio::PortfolioDoc,
        live: bool,
        until: Option<std::time::Instant>,
    ) {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return;
        };
        let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
            return;
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        {
            let guard = self.inner.provenance.read().ok();
            let prov = guard.as_ref().and_then(|g| g.get(machine));
            crate::pending_collect::apply_curator_labels(doc, &installed, prov, chain_id);
            // Each row's governing packages.
            crate::portfolio::attach_package_ids(doc, prov);
        }
        #[cfg(feature = "write")]
        {
            let ctx = self.pipeline();
            if live {
                crate::pending_collect::probe::attach_until(
                    &ctx, machine, chain_id, &installed, doc, until,
                )
                .await;
            } else {
                crate::pending_collect::probe::attach_from_snapshot(
                    &ctx, machine, chain_id, &installed, doc,
                )
                .await;
            }
        }
        #[cfg(not(feature = "write"))]
        let _ = (live, until);
    }

    /// Compact policy context on the portfolio doc (write builds only).
    #[cfg(feature = "write")]
    async fn attach_policy_block(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        doc: &mut crate::portfolio::PortfolioDoc,
        read_limit: Option<std::time::Duration>,
    ) {
        doc.policy = Some(
            crate::pipeline::portfolio_policy_block(
                &self.pipeline(),
                machine,
                cfg,
                &doc.guardrails.operating_mode,
                read_limit,
            )
            .await,
        );
    }

    #[cfg(not(feature = "write"))]
    async fn attach_policy_block(
        &self,
        _machine: &str,
        _cfg: &crate::settings::MachineConfig,
        _doc: &mut crate::portfolio::PortfolioDoc,
        _read_limit: Option<std::time::Duration>,
    ) {
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct EmptyArgs {}

/// `health_check`: only whether to give the full answer.
#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct HealthCheckArgs {
    /// Pass true for the full answer. By default the answer is short: anything
    /// wrong, partial, stale, missing or unreadable is always in it, and
    /// `left_out` says what was left out.
    #[serde(default)]
    pub detail: Option<bool>,
}

/// `get_onboarding_status`: a safe, a chain, or neither.
///
/// Quick Setup is keyed by CHAIN — the safe does not exist yet while it runs —
/// so this tool answers per chain as well as per safe. `chain` selects one
/// configured chain's quick-setup picture; omitted, the picture covers the
/// safe's chain when the safe is configured, and every chain under
/// `[rpc_urls]` otherwise. (These docs ship as the tool schema's descriptions,
/// so they explain the code, not the history.)
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OnboardingStatusArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// A chain name from `[rpc_urls]`, or an Orbit-supported chain (`base`,
    /// `mainnet`) not yet listed there. Against an existing Safe on another
    /// chain this is add-a-chain: confirm signers; `already_held` skips mint.
    pub chain: Option<String>,
    /// #163: once setup is complete and verified, the finished setup steps
    /// are left out (`onboarding_complete: true`). Pass true for the full
    /// picture: every stage, receipt and check. Ignored while unfinished.
    #[serde(default)]
    pub detail: Option<bool>,
}

/// One chain for `configure_safe`.
///
/// `expecting` is load-bearing, not decoration. serde's default message for a
/// struct names the RUST TYPE — `expected struct ConfigureSafeChain` — and
/// that identifier appears nowhere a user can see: not in `--help`, not in the
/// tool description, nowhere. A persona pass walked into it by typing the
/// obvious `--chains '["base"]'` and was told to go and find a type it had no
/// way to look up. The remedy a refusal owes is the SHAPE.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(
    expecting = "an object per chain, not a bare name — e.g. [{\"chain\": \"base\"}], or [{\"chain\": \"base\", \"module\": \"0x…\"}]. Fields: chain (required), rpc (optional), module (optional)"
)]
pub struct ConfigureSafeChain {
    /// The chain name (`mainnet`, `base`, or a name of your own with `rpc`).
    pub chain: String,
    /// RPC URL — required for a chain with no built-in endpoint and no
    /// `[rpc_urls]` entry yet.
    #[serde(default)]
    pub rpc: Option<String>,
    /// The makinaX module on this chain, when you know it (0x…). Verified on
    /// the chain before it is written; a reachable chain that says no-code or
    /// wrong-interface means it is NOT written.
    #[serde(default)]
    pub module: Option<String>,
}

/// `configure_safe`: an EXISTING Safe into the config (Options 2/3).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigureSafeArgs {
    /// The Safe: FULL 0x + 40-hex, CHECKSUM case exactly as the wallet shows it.
    pub safe: String,
    /// The chains to configure it on, as an array of OBJECTS — not chain
    /// names. Each element: `chain` (required), `rpc` (optional), `module`
    /// (optional). Example: `[{"chain": "base"}]`, or `[{"chain": "base",
    /// "module": "0x…"}]`. Omitted: every built-in chain is probed and the
    /// ones where a Safe-shaped contract answers are taken — which on a Safe
    /// that exists on several chains configures ALL of them, so name the ones
    /// you mean if that is not what you want.
    #[serde(default)]
    pub chains: Option<Vec<ConfigureSafeChain>>,
    /// Default true: write the config (timestamped backup first) and
    /// hot-reload. `false`: report the probes, identifications and the blocks
    /// that WOULD be written; nothing changes.
    #[serde(default)]
    pub apply_config: Option<bool>,
    /// true: take one connected wallet that this Orbit never set up and can't
    /// act for out of Orbit's list on this device, instead of connecting one.
    /// Nothing happens on the network. Ask the user first and name the wallet;
    /// never do it on your own idea. A wallet without Orbit's module can't be
    /// connected again afterwards; say so before you ask. `safe` may then also
    /// be its name from list_safes. Refused for a wallet set up with this
    /// Orbit, for one with Orbit's module that the user confirmed with a
    /// signature, for one where a key of this Orbit has a role, while something
    /// is still open for it, once any limits were signed, or when anything
    /// can't be checked.
    #[serde(default)]
    pub disconnect: Option<bool>,
}

/// One installed position whose debt declaration could not be read: the template is
/// unresolvable at the pinned integrations ref. Distinct from "not debt".
#[cfg(feature = "write")]
#[derive(Debug, Clone)]
pub(crate) struct UnclassifiableInstalled {
    pub package_id: String,
    pub position_id: String,
    pub instruction_key: String,
    pub error: String,
}

/// V18-CODES: `record_access_code`, the early-access code.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordAccessCodeArgs {
    /// The owner's access code exactly as they typed it (any case, with or
    /// without hyphens or the ORB- prefix). Only whitespace is trimmed.
    pub access_code: String,
    /// VAT D2: the owner's whole reply to the first question, as they typed
    /// it, when get_onboarding_status asks for the Terms too. Orbit records
    /// the acceptance only if the reply itself agrees: "I accept", "I agree",
    /// "accepted" or "agreed". The access code may be in the same message.
    /// Never written by the agent.
    #[serde(default)]
    pub terms_reply: Option<String>,
    /// `ask_first.terms.text_hash` from get_onboarding_status. Pass it only
    /// when you showed the owner the first question (Orbit's Terms, then the
    /// ask for the access code) BEFORE they sent this code: sending the code
    /// is then their acceptance of the Terms, recorded only when the code is
    /// accepted. Leave it out when the code came before the question. Never
    /// pass it to accept for the owner.
    #[serde(default)]
    pub shown_terms_hash: Option<String>,
}

/// VAT D2: `record_terms_reply`, when only Orbit's Terms are left to accept.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordTermsReplyArgs {
    /// The owner's own reply, as they typed it. Orbit records the acceptance
    /// only if it agrees: "I accept", "I agree", "accepted" or "agreed". A
    /// question, a doubt or a bare "yes" does not count.
    pub user_reply: String,
}

/// `record_onboarding_surface`: wizard vs chat, before a Safe address.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordOnboardingSurfaceArgs {
    /// Preferred setup surface: "wizard" or "chat", including on a VM.
    pub surface: String,
    /// Optional explicit network from get_onboarding_status.networks.
    /// Choose before entering an RPC; omitted preserves an existing choice.
    #[serde(default)]
    pub chain: Option<String>,
    /// Optional reported reachability: local | user_forward | unavailable | unknown.
    /// Advisory only; never required for choosing or serving the wizard.
    #[serde(default)]
    pub browser_access: Option<String>,
    /// Actual user-confirmed path/evidence; required with browser_access.
    /// Host reachability declarations do not gate browser setup.
    /// Describe the access method; never include bearer URLs or tokens.
    #[serde(default)]
    pub browser_evidence: Option<String>,
}

/// `record_rpc_profile`: private/paid (recommended) or public, before signers.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordRpcProfileArgs {
    /// Setup only: exact setup destination and, for add-chain, the reviewed
    /// source context. Leave it out to change the connection of a network
    /// that already has a configured Safe.
    #[serde(default)]
    pub setup_scope: Option<crate::onboard::setup_scope::Scope>,
    /// "private" (recommended/paid) or "public" (fragile/slow).
    /// Aliases: paid, alchemy, infura → private; publicnode → public.
    pub kind: String,
    /// Required for private. Ignored for public unless the chain has no
    /// measured publicnode URL.
    #[serde(default)]
    pub url: Option<String>,
    /// #157: instead of url, an ordered list: the first is used first (your
    /// private address), the rest are fallbacks in order. Each is checked
    /// like url. Saved exactly as given.
    #[serde(default)]
    pub urls: Vec<String>,
    /// Target network. Defaults to the explicitly selected initial chain; otherwise required.
    #[serde(default)]
    pub chain: Option<String>,
    /// #261: only when the answer asked for the owner's signature (a change
    /// that replaces, removes or reorders a set-up network's connections):
    /// its `confirm` reference, with the same request.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The signature the owner pasted back from the signing link.
    #[serde(default)]
    pub signature: Option<String>,
    /// Only for a contract-wallet owner (EIP-1271): its address.
    #[serde(default)]
    pub signer_address: Option<String>,
    /// D1: kind=public over a network whose connection is the owner's own
    /// (private) one is refused unless this is true. Only when the owner
    /// explicitly asked to switch to the public connection.
    #[serde(default)]
    pub replace_private: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresentSubscriptionQuoteArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// `basic` or `pro`. Omit to quote both signed tiers (and measured rails).
    #[serde(default)]
    pub tier: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmSubscriptionArgs {
    /// `basic` or `pro` — must match a quoted tier.
    pub tier: String,
    /// Exact reviewed Base payer and quote reference returned by present_subscription_quote.
    pub payment: crate::onboard::subscription_consent::Reference,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordWorkingKitStepArgs {
    /// `aha_deposit` | `aha_swap` | `guardian_funded` | `watchdog_prepared`
    pub step: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareWatchdogArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    #[schemars(with = "Option<crate::tools::arg_schema::EvmAddress>")]
    pub expected_safe: Option<alloy::primitives::Address>,
    pub expected_chain_id: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FundGuardianArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Only `native` is supported; omitted means native. Tokens cannot fund guardian gas.
    #[serde(default)]
    pub token: Option<String>,
    /// Optional assertion of the exact fixed amount in the active root, in native base units.
    #[serde(default)]
    pub amount_raw: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordQuickSetupInputsArgs {
    #[serde(default)]
    pub setup_scope: Option<crate::onboard::setup_scope::Scope>,
    /// A chain name from `[rpc_urls]` — inputs are per chain (one answer is
    /// recorded per chain you name; call again for another chain).
    pub chain: String,
    /// Explicit signed-package scope and owner submission route. Required for measured
    /// networks without the standard working-kit corridor; does not enable a factory.
    /// proposal_transport may be omitted: Safe app queue where verified, else owner_export.
    #[serde(default)]
    pub setup_plan: Option<crate::onboard::setup_plan::SetupPlanInput>,
    /// The addresses that will OWN the Safe when the operator hands it over:
    /// FULL 0x + 40-hex, CHECKSUM case, no duplicates.
    pub signers: Vec<String>,
    /// How many of them must sign (1..=signers.len()).
    pub threshold: u64,
    /// D4's tier: "free" | "basic" | "pro". Optional — absent is NEVER ASKED,
    /// recorded as such, and the gather re-asks on resume.
    #[serde(default)]
    pub tier: Option<String>,
    /// D5's preset pick: "cautious" | "balanced" | "active" ("conservative"
    /// is accepted as the old spelling and normalized).
    #[serde(default)]
    pub preset: Option<String>,
    /// D5's anchor B — how much value will be kept on the Safe, as a decimal
    /// in the accounting currency. Every money cap is sized from it.
    #[serde(default)]
    pub balance_anchor: Option<String>,
    /// The debt answer, ONLY if the user gave one explicitly. Never derived
    /// here: silence is recorded as silence, and the preset column (or an
    /// installed debt package) answers at PROPOSAL time, where removal of the
    /// package can still change the answer.
    #[serde(default)]
    pub allow_debt: Option<bool>,
    /// The wait between actions of the same kind, in seconds: 30, 120, 600
    /// or 1800. Omitted, a new network copies the source Safe's wait and
    /// otherwise the care level (preset) sets it: cautious 600, balanced
    /// 120, active 30. With neither, the setup batch stops with code
    /// module_cooldown_choice_needed until the user answers.
    #[serde(default)]
    pub module_cooldown_seconds: Option<u64>,
    /// 0.1.4 tiers: the owner's style, "saving" | "investing" | "trading".
    /// Pass it only when the user chose it. With the tier it decides which
    /// layer packages setup suggests, and compose takes a layer's positions
    /// for that style only.
    #[serde(default)]
    pub style: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MachineArg {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetContextArgs {
    /// Safe name to make sticky-default for subsequent calls.
    #[serde(rename = "safe")]
    pub machine: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResetIndexArgs {
    /// If omitted, clears the index for ALL machines.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

/// #260: `set_history_retention`. Give at most one; none reads the setting.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetHistoryRetentionArgs {
    /// Keep every portfolio reading for this many days; older readings thin
    /// to the last one of each day.
    pub days: Option<u64>,
    /// true: keep every reading (thinning off).
    pub keep_everything: Option<bool>,
    /// true: drop the chat choice and use `[mcp] snapshot_retention_days`
    /// from config.toml (30 days unless changed there).
    pub use_config: Option<bool>,
}

/// #264: `set_rpc_usage_mode`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetRpcUsageModeArgs {
    /// `low` (check every 300 s), `medium` (every 60 s, the default) or
    /// `high` (every 20 s).
    pub mode: crate::rpc_usage::RpcUsageMode,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetPortfolioArgs {
    /// Machine name, or "*" for all machines. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Force an immediate on-chain re-read instead of serving the cached snapshot.
    #[serde(default)]
    pub fresh: bool,
    /// Extra token addresses to `balanceOf` on a fresh read (unioned as
    /// `registered_in=discovered`). After a swap, pass input AND output.
    /// 0x addresses only: a symbol such as "USDC" is refused here (use the
    /// addresses a swap quote returned in `input.token` and `output.token`).
    #[serde(default)]
    pub tokens: Option<Vec<String>>,
    /// Pass true for the full answer. By default the answer is short: anything
    /// wrong, partial, stale, missing or unreadable is always in it, and
    /// `left_out` says what was left out.
    #[serde(default)]
    pub detail: Option<bool>,
    /// Internal (the owner page's Home), never part of the tool's input:
    /// serve each Safe's saved reading only, never reading the chain.
    #[serde(skip)]
    #[schemars(skip)]
    pub saved_only: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetHistoryArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Range start: RFC3339 timestamp or unix seconds. Default: 30 days ago.
    pub from: Option<String>,
    /// Range end: RFC3339 timestamp or unix seconds. Default: now.
    pub to: Option<String>,
    /// "hourly" or "daily" (default "daily"). Ignored for view="events".
    pub resolution: Option<String>,
    /// "values" (default): NAV + per-position series. "events": what happened,
    /// when, initiated by whom (from the synced event ledger). A long list
    /// comes in pages: `more` says so.
    pub view: Option<String>,
    /// `next_cursor` of the previous page, for view="events". The window
    /// stays the first page's; from and to are ignored.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetMarketContextArgs {
    /// Safe name, or "*" for a short answer about every configured safe.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// #184: fetch the curator feed now. Omitted: fetch once when this
    /// process holds no current data (a one-shot command, or a process that
    /// only watches), at most once per the feed's own interval. `true`:
    /// fetch now even when data is held. `false`: answer from what this
    /// process already holds.
    #[serde(default)]
    pub refresh: Option<bool>,
    /// Pass true for the full answer. By default the answer is short: anything
    /// wrong, partial, stale, missing or unreadable is always in it, and
    /// `left_out` says what was left out.
    #[serde(default)]
    pub detail: Option<bool>,
    /// `next_cursor` of the previous page. A long full answer comes in pages:
    /// `more` says so. Only with detail=true.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetConfirmationArgs {
    /// The pending review/confirmation id (pc_…).
    pub pending_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetBalancesArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Force an immediate on-chain re-read instead of serving the cached snapshot.
    #[serde(default)]
    pub fresh: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetOraclePriceArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The TOKEN to price (not the Base network): its 0x token address on this
    /// Safe's chain, or, in the read-write build, a symbol naming exactly one
    /// of this Safe's tokens (as get_swap_quote takes it).
    pub base: String,
    /// Optional quote token, as for `base`. If omitted, returns reference price (vs. accountingCurrency / USD).
    pub quote: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListActionsArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Optional filter, e.g. "morpho" or "across-v2".
    pub protocol: Option<String>,
    /// Optional filter on instruction kind: "management" | "accounting" | "harvest" | "flashloan_management".
    pub kind: Option<String>,
    /// Pass true for the full answer. By default the answer is short: anything
    /// wrong, partial, stale, missing or unreadable is always in it, and
    /// `left_out` says what was left out.
    #[serde(default)]
    pub detail: Option<bool>,
}

/// `get_billing_status`: the curator's billing picture for one safe.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BillingStatusArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Defaults to true for payment recovery. False makes a passive dashboard
    /// read: GET only, without index reconciliation or progress-file writes.
    pub refresh_index: Option<bool>,
}

/// `check_now`: collect one period. CS #86 requires `tier` or the call is
/// poke+join only (no pull). The Safe still comes from the key binding.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckNowArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// `basic` or `pro`. Required. Empty body does not collect.
    pub tier: String,
    /// Exact explicitly confirmed quote. Old global tier confirmation is not payment authority.
    pub payment: Option<crate::onboard::subscription_consent::Reference>,
}

/// `list_executions`: the execution ledger — what was broadcast, on which
/// sim receipt, under which mandate verdict, and how any review resolved.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListExecutionsArgs {
    /// Continue from the returned next_cursor, preserving filters.
    pub cursor: Option<String>,
    /// Filter to one safe. Omit for every safe (this ledger is fleet-wide;
    /// the default context is NOT applied, so an omitted `safe` means all).
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Only executions at/after this RFC3339 timestamp or unix seconds.
    /// Default: 14 days ago.
    pub since: Option<String>,
    /// Cap on rows returned. Default 50, maximum 500.
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListOperationsArgs {
    /// Continue from the returned next_cursor, preserving filters.
    pub cursor: Option<String>,
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Filter to one status (e.g. "executed_attested", "manual_check_required").
    /// Omit for every status, closed ones included.
    pub status: Option<String>,
    /// Only operations updated at/after this RFC3339 timestamp or unix
    /// seconds. Default: 14 days ago.
    pub since: Option<String>,
    /// Cap on rows returned. Default 50, maximum 500 — the ledger grows
    /// without limit, so this read is always bounded.
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IncompleteOpsArgs {
    /// Continue from the returned next_cursor, preserving filters.
    pub cursor: Option<String>,
    /// Limit to one safe. Omit for every configured safe.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Only operations updated at/after this RFC3339 timestamp or unix seconds.
    /// Default: every one still open.
    pub since: Option<String>,
    /// Cap on rows returned. Default and maximum 500.
    pub limit: Option<u32>,
    /// Pass true to also list the action attempts that never reached the
    /// chain (left out by default, with their count in `never_sent_left_out`).
    #[serde(default)]
    pub detail: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetPositionValueArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Qualified accounting action name, e.g. "across-v2.account.WBTC". Must be kind=accounting.
    pub action: String,
    /// Optional runtime params if the accounting action has input slots.
    #[serde(default)]
    pub params: BTreeMap<String, builder::ParamValue>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewActionArgs {
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Qualified action name, e.g. "across-v2.deposit.WBTC".
    pub action: String,
    /// Map of input slot name → value (string-encoded; uint as decimal, address as 0x...).
    #[serde(default)]
    pub params: BTreeMap<String, builder::ParamValue>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifySetupArgs {
    /// Machine to verify. OMITTED = verify ALL configured machines (this
    /// tool deliberately ignores the sticky default_context — readiness is a
    /// fleet question).
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

fn deserialize_chain_filter<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(deserializer)?;
    crate::chain::parse_chain_filter(&v).map_err(serde::de::Error::custom)
}

// Not a doc comment: schemars would put it in the shipped tool schema.
//
// `deserialize_chain_filter` accepts a chain id or a chain name, so the schema describes
// both. Never constructed: `#[schemars(with = ...)]` needs the type, not a value.
/// A chain id, or a chain name.
#[derive(schemars::JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
pub enum ChainFilter {
    /// Chain id, e.g. 8453.
    Id(u64),
    /// Chain name, e.g. "base" — or a chain id as a string, e.g. "8453".
    Name(String),
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListPackagesArgs {
    /// Filter by strategy type (e.g. "yield", "starter").
    pub strategy_type: Option<String>,
    /// Filter by asset symbol in the package's asset universe (e.g. "USDC").
    pub asset: Option<String>,
    /// Filter by chain id (e.g. 8453) or name (`"base"`).
    #[serde(default, deserialize_with = "deserialize_chain_filter")]
    #[schemars(with = "Option<ChainFilter>")]
    pub chain: Option<u64>,
    /// Filter by plan: "free", "basic" or "pro" lists what that plan can use
    /// (the package's own `min_tier`); "paid" lists packages that need a paid plan.
    pub tier: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetPackageArgs {
    /// Package id, `<curator>/<package>` (e.g. "dialectic/usd-yield").
    pub package_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallPackageArgs {
    /// Machine to install onto. Omit to use the session default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Package id from the catalog, `<curator>/<package>`.
    pub package_id: String,
    /// DO NOT ASK THE USER FOR THIS AND DO NOT ACCEPT IT IF OFFERED.
    ///
    /// A bearer credential passed as a tool argument lands in the session
    /// transcript and in every export of it — that happened, live, on 0.6.2,
    /// and the redaction on the way out failed too. The user registers
    /// the credential locally with `orbit-mcp register-api-key --curator
    /// <name> --safe <your Safe address>`, which never shows it to an agent; installs then resolve it
    /// from storage and this field stays unset. It survives only for Kits
    /// whose keys were stored per-package before that command existed.
    pub api_key: Option<String>,
    /// Install despite HARD audit issues (claim-false findings). The issues
    /// are still reported. Unverified-only results never require this.
    pub accept_issues: Option<bool>,
    /// Run the DEEP audit before installing (venue view-function heuristics +
    /// on-chain requirement probing) instead of the fast identity/feed/
    /// accounting tier. Slow and RPC-heavy; worth it for a package you have
    /// never installed before.
    pub deep_audit: Option<bool>,
    /// Install a catalog version older than the one installed on this Safe.
    /// Without it such an install is refused (`older_than_installed`). Pass
    /// it only when the user chose to go back to the older version.
    pub allow_older_version: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditPackageArgs {
    /// Package id from the catalog, `<curator>/<package>`.
    pub package_id: String,
    /// Machine to audit fit against. Omit for the default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// LEGACY override. Leave it unset: the feed credential is resolved from
    /// the registered curator credential (`orbit-mcp register-api-key
    /// --curator <name> --safe <your Safe address>`), then
    /// from the installed package record. Passing a secret to a tool call puts
    /// it in the session transcript, and in every export of it.
    pub api_key: Option<String>,
    /// `"standard"` (default — identity, feed, accounting; ~3 chain reads per
    /// position) or `"deep"` (adds venue view-function heuristics and
    /// on-chain requirement probing: many more reads, minutes on a public
    /// RPC). Skipped checks are always listed, never silently dropped.
    pub depth: Option<String>,
    /// Explicit offline compiler sources: separate Git checkouts at immutable commits.
    /// Requires the reviewed default and the signed manifest's declared source.
    /// Validates and snapshots Git objects, never fetches; invalid/missing sources refuse.
    pub staged_sources: Option<Vec<crate::packages::audit_sources::StagedAuditSource>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComposeAddPackage {
    pub package_id: String,
    /// Subset of the package's positions; omit for ALL in-scope-chain ones.
    pub position_ids: Option<Vec<String>>,
}

/// The shape `bridge_loss_cap_bps` takes, stated in the words a refusal needs.
const CAP_OVERRIDE_HELP: &str = "bridge_loss_cap_bps is a MAP of bridgeId → basis points, e.g. \
     {\"1\": 500} to set Across to 500bps. Known bridgeIds: 1 = Across v4, 2 = LayerZero OFT, \
     3 = CCTP v2.";

/// Parse the owner's cap overrides, refusing shapes that would guess at intent.
///
/// A bare scalar is refused: a loss cap is a risk decision per bridge, and one number must
/// never be spread across every declared bridge id. The error text names the map shape with an example.
fn de_cap_overrides<'de, D>(
    d: D,
) -> std::result::Result<Option<std::collections::BTreeMap<u16, u32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;
    let Some(raw) = Option::<serde_json::Value>::deserialize(d)? else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(obj) = raw.as_object() else {
        return Err(D::Error::custom(format!(
            "bridge_loss_cap_bps must be a map, got {raw}. {CAP_OVERRIDE_HELP} A bare number is \
             refused on purpose: it would apply one risk number to every bridge id, including ones \
             you did not consider."
        )));
    };
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in obj {
        let id: u16 = k.parse().map_err(|_| {
            D::Error::custom(format!(
                "bridge_loss_cap_bps key {k:?} is not a bridgeId. {CAP_OVERRIDE_HELP}"
            ))
        })?;
        if crate::bridges::BridgeKind::from_id(id).is_none() {
            return Err(D::Error::custom(format!(
                "bridge_loss_cap_bps names bridgeId {id}, which Orbit does not recognise. \
                 {CAP_OVERRIDE_HELP}"
            )));
        }
        let bps = v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                D::Error::custom(format!(
                    "bridge_loss_cap_bps[{k:?}] must be a whole number of basis points, got {v}. \
                     {CAP_OVERRIDE_HELP}"
                ))
            })?;
        out.insert(id, bps);
    }
    Ok(Some(out))
}

/// Which packages a `compose_root` call is asking for.
///
/// Omitted and explicitly empty are different: omitting defaults to everything installed; an
/// explicit list is honoured exactly as given, `[]` included.
fn compose_selection(
    explicit: Option<Vec<ComposeAddPackage>>,
    installed: &[String],
) -> Vec<ComposeAddPackage> {
    match explicit {
        Some(list) => list,
        None => installed
            .iter()
            .map(|package_id| ComposeAddPackage {
                package_id: package_id.clone(),
                position_ids: None,
            })
            .collect(),
    }
}

/// Where `compose_root`'s package list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectionSource {
    /// The caller named the packages.
    Explicit,
    /// Omitted on an unrooted Safe with a confirmed setup selection. That selection is the user's
    /// explicit choice, so it counts as explicit for every gate (template checks, transfer binding).
    SetupPlan,
    /// Omitted otherwise: everything installed.
    Installed,
}

/// Resolve the package list once, before any gate reads it, so the async-actions and mandate
/// gates see the same list as compose.
pub(crate) fn resolve_compose_selection(
    explicit: Option<Vec<ComposeAddPackage>>,
    unrooted_plan: Option<&crate::onboard::setup_plan::SetupPlan>,
) -> (Option<Vec<ComposeAddPackage>>, SelectionSource) {
    match (explicit, unrooted_plan) {
        (Some(list), _) => (Some(list), SelectionSource::Explicit),
        (None, Some(plan)) => (
            Some(
                plan.package_ids
                    .iter()
                    .map(|id| ComposeAddPackage {
                        package_id: id.clone(),
                        position_ids: None,
                    })
                    .collect(),
            ),
            SelectionSource::SetupPlan,
        ),
        (None, None) => (None, SelectionSource::Installed),
    }
}

/// The `package_selection` field of every compose response: what was composed and why that set.
fn package_selection_text(source: SelectionSource) -> &'static str {
    match source {
        SelectionSource::Installed => "all installed packages (`add_packages` was omitted)",
        SelectionSource::SetupPlan => "the confirmed setup selection (`add_packages` was omitted)",
        SelectionSource::Explicit => "the packages named in `add_packages`",
    }
}

/// The empty-caliber refusal, which names the remedy (the exact argument that would compose the installed packages).
fn empty_caliber_refusal(source: SelectionSource, installed: &[String]) -> String {
    let defaulted_to_installed = source == SelectionSource::Installed;
    if source == SelectionSource::SetupPlan {
        // The caller omitted `add_packages` and the confirmed setup selection was composed, so the
        // step that works is a different selection, carried in `data.next_action` by the caller.
        return "composition would produce an EMPTY caliber — the packages confirmed for setup \
                contributed no positions on this chain, and none declares runtime configuration \
                for it either. Composing them again gives the same result. Choose packages for \
                setup that have permissions on this network, then compose again."
            .to_string();
    }
    let cause = if defaulted_to_installed {
        "every installed package contributed no positions on this chain"
    } else {
        "the packages you named contributed no positions"
    };
    let remedy = if installed.is_empty() {
        "no package is installed on this safe yet: `list_packages`, then `install_package`, then \
         compose again"
            .to_string()
    } else if defaulted_to_installed {
        // When every installed package was already composed and still contributed nothing, the cause
        // is not the caller's selection: those packages declare no rootable position on this chain.
        format!(
            "this safe's installed package(s) — {} — were all composed, and none of them declares \
             a rootable position on this chain, and none declares runtime configuration (feed \
             routes, swapper targets, bridge settings) for it either — a package with \
             configuration but no positions composes a configuration-only batch instead of this \
             refusal. Install a package that has positions on this chain, or ask its curator for \
             a chain section that does; nothing you pass to this tool can compose a root out of \
             packages that contain none.",
            installed.join(", ")
        )
    } else {
        format!(
            "this safe HAS {} installed package(s) — {}. Omit `add_packages` entirely to compose \
             all of them, or name the ones you want: `--add_packages \
             '[{{\"package_id\":\"{}\"}}]'`",
            installed.len(),
            installed.join(", "),
            installed[0]
        )
    };
    format!("composition would produce an EMPTY caliber — {cause}. {remedy}")
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComposeRootArgs {
    /// Exact Gas Top Up revision reviewed by the caller; required for non-skipped binding.
    pub gas_top_up_revision: Option<String>,
    /// Exact Token Transfers revision reviewed by the caller; required for non-skipped binding.
    pub erc20_allowlist_revision: Option<String>,
    /// Exact saved native-market draft revision displayed to the user.
    /// Required when applying a non-skipped native market template binding.
    pub perp_market_revision: Option<String>,
    /// Safe whose root to compose. Omit for the default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Installed packages whose positions to add.
    ///
    /// OMIT to compose every package installed on this safe — which is what
    /// "I installed it, so it is there" reasonably expects, and what the
    /// natural next command after `install_package` needs to do something.
    ///
    /// An EXPLICIT list is honoured exactly as given, including an empty one:
    /// omitting the argument and passing `[]` are different statements, and
    /// only the first is a request to be helped. Pass a list to compose a
    /// subset, or `position_ids` within an entry to compose part of a package.
    pub add_packages: Option<Vec<ComposeAddPackage>>,
    /// Existing position ids to drop from the caliber.
    pub remove_position_ids: Option<Vec<String>>,
    /// WHY a position is being left out, keyed by position id.
    /// Every dropped position is recorded in `omitted_or_coordination`
    /// either way — a user authorizing a root must see what is NOT in it —
    /// but only the caller knows the motivation; state it here so the
    /// record carries it instead of "no reason stated".
    pub exclusion_reasons: Option<std::collections::BTreeMap<String, String>>,
    /// Default true: existing positions are carried (and PROVEN unchanged).
    pub keep_existing: Option<bool>,
    /// Deliberate migrations only: proceed although kept positions changed
    /// (a full per-position diff is reported).
    pub accept_changed_existing: Option<bool>,
    /// Bundle the safe's MISSING runtime-requirement set-calls into
    /// the same owner batch, BEFORE setAllowedInstrRoot (default true) —
    /// one signing session per chain.
    pub include_requirements: Option<bool>,
    /// Proceed although a NEW position failed its open/close fork
    /// test (you are authorizing a position you cannot operate).
    pub accept_inoperable: Option<bool>,
    /// Default true. `probe=false` composes WITHOUT the fork operability
    /// probe, for the two consumers where the question cannot apply or must
    /// not cost a fork: the packages PUBLISH gate (there is no Safe at publish
    /// time, so operability is unaskable — spawning anvil in CI for it is
    /// pure cost) and the onboarding e2e's fast deterministic compose.
    ///
    /// THE CONSTRAINT: with the probe off, every position reports
    /// `unverified` with reason `probe_disabled` — NEVER `operable`. A
    /// composition that skipped its probe must never be indistinguishable
    /// from one that passed it.
    pub probe: Option<bool>,
    /// Probe ONLY these position ids; every other position reports
    /// `unverified` / `probe_disabled` (scoped out). Mutually exclusive with
    /// `probe=false`.
    pub probe_positions: Option<Vec<String>>,
    /// DEPRECATED, accepted and IGNORED (Ale, 2026-08-10). Declared feed
    /// routes are now always emitted: Orbit takes the curator's routes as
    /// given and does not decide, from a token's on-chain shape, whether the
    /// curator should have declared one. Preventing double-counting is the
    /// curator's job at publish time. Passing this changes nothing; it is
    /// kept for one release so an agent that still sends it does not
    /// hard-error mid-onboarding.
    pub accept_suspect_routes: Option<bool>,
    /// OWNER OVERRIDE, as a MAP of bridgeId → loss cap in bps:
    /// `{"1": 500}` sets Across to 500bps. Known bridgeIds: 1 = Across v4,
    /// 2 = LayerZero OFT, 3 = CCTP v2.
    ///
    /// This is the non-technical path — "set my Across cap to 500bps" — and it is
    /// a REQUEST, not a conformance fix: the call is emitted whenever the
    /// requested value differs from what the module currently holds, whether or
    /// not the requirement's own check is already satisfied. The note records it
    /// as `owner_override` with the suggestion it replaced, so an owner decision
    /// is never presented as a curator's.
    #[serde(default, deserialize_with = "de_cap_overrides")]
    // schemars renders a BTreeMap with a NON-STRING key as `patternProperties`
    // plus `additionalProperties: false`. JSON Schema object keys are always
    // strings, so that is technically correct and practically useless: an agent
    // reading the schema finds an object with no `properties` and additional
    // properties forbidden, and concludes nothing can be passed — which is
    // exactly what happened on a live host ("documented in prose but absent from
    // the schema"). Describing the wire shape as string→integer makes the field
    // discoverable and keeps a strict validator from rejecting `{"1": 500}`.
    #[schemars(with = "Option<std::collections::BTreeMap<String, u32>>")]
    pub bridge_loss_cap_bps: Option<std::collections::BTreeMap<u16, u32>>,
    /// The owner's chosen wait between actions of the same kind, in seconds:
    /// 30, 120, 600 or 1800. Pass it only when the user chose it; never pick one.
    /// A permissions update on a module with no wait stops with code
    /// module_cooldown_choice_needed until the user answers.
    #[serde(default)]
    pub module_cooldown_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelfUpdateArgs {
    /// Omit for the newest release. A chosen release (vX.Y.Z or
    /// vX.Y.Z-rc.N) newer than the running one installs directly; an older
    /// or equal one first needs the owner's signature (see `confirm`).
    pub tag: Option<String>,
    /// Go back to the binaries kept from before the last update. Needs the
    /// owner's signature first (see `confirm`).
    pub rollback: Option<bool>,
    /// Going back only, with the owner's signature: the `confirm` reference
    /// from the answer that gave the signing link, with the same tag or
    /// rollback. Good once, for one hour. Never enough on its own.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Going back only: the signature the owner pasted back from the
    /// signing link.
    #[serde(default)]
    pub signature: Option<String>,
    /// Only for a contract-wallet owner (EIP-1271): its address.
    #[serde(default)]
    pub signer_address: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetPackagePricesArgs {
    /// Safe whose installed packages' oracle routes to read. Omit for the
    /// default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackageHealthArgs {
    /// Machine whose installed packages to health-check. Omit for default.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Pass true for the full reports. By default the answer is short:
    /// everything found wrong is always in it, and `left_out` says what isn't.
    #[serde(default)]
    pub detail: Option<bool>,
}

/// `list_owner_targets` / `remove_owner_target`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OwnerTargetArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The target's label (`remove_owner_target` only).
    #[serde(default)]
    pub label: Option<String>,
}

/// `add_owner_target`: a recipient the OWNER names, that Orbit will
/// compose as its own egress leaf (`owner:<label>`). Nothing is live until the
/// owner signs the root that carries it.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddOwnerTargetArgs {
    /// Machine name from `[safes.*]` config. Falls back to default_context if omitted.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Owner-chosen label, unique per safe (e.g. "USDC - Binance spot").
    pub label: String,
    /// The recipient: the FULL 0x + 40-hex address in CHECKSUM case, exactly as
    /// the wallet or explorer shows it. No ENS names, no truncation.
    pub recipient: String,
    /// "erc20" (needs `token`) — "native" is not composable in this build and
    /// is refused naming why.
    pub kind: String,
    /// The token to move (checksummed), for `kind = "erc20"`.
    #[serde(default)]
    pub token: Option<String>,
    /// Who typed it: "console" | "cli" | "agent". Recorded, not trusted — the
    /// owner's root signature is the boundary.
    #[serde(default)]
    pub added_via: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemovePackageArgs {
    /// Machine to remove from. Omit to use the session default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// Installed package id to remove.
    pub package_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportModuleStateArgs {
    /// Machine whose CURRENT module to export. Omit for the default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GenerateOnboardingBatchArgs {
    /// Safe to onboard. Omit for the default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// DEPRECATED, accepted and IGNORED (Ale, 2026-08-10). Declared feed
    /// routes are now always emitted: Orbit takes the curator's routes as
    /// given and does not decide, from a token's on-chain shape, whether the
    /// curator should have declared one. Preventing double-counting is the
    /// curator's job at publish time. Passing this changes nothing; it is
    /// kept for one release so an agent that still sends it does not
    /// hard-error mid-onboarding.
    pub accept_suspect_routes: Option<bool>,
    /// OWNER OVERRIDE, as a MAP of bridgeId → loss cap in bps:
    /// `{"1": 500}` sets Across to 500bps. Known bridgeIds: 1 = Across v4,
    /// 2 = LayerZero OFT, 3 = CCTP v2.
    ///
    /// This is the non-technical path — "set my Across cap to 500bps" — and it is
    /// a REQUEST, not a conformance fix: the call is emitted whenever the
    /// requested value differs from what the module currently holds, whether or
    /// not the requirement's own check is already satisfied. The note records it
    /// as `owner_override` with the suggestion it replaced, so an owner decision
    /// is never presented as a curator's.
    #[serde(default, deserialize_with = "de_cap_overrides")]
    // schemars renders a BTreeMap with a NON-STRING key as `patternProperties`
    // plus `additionalProperties: false`. JSON Schema object keys are always
    // strings, so that is technically correct and practically useless: an agent
    // reading the schema finds an object with no `properties` and additional
    // properties forbidden, and concludes nothing can be passed — which is
    // exactly what happened on a live host ("documented in prose but absent from
    // the schema"). Describing the wire shape as string→integer makes the field
    // discoverable and keeps a strict validator from rejecting `{"1": 500}`.
    #[schemars(with = "Option<std::collections::BTreeMap<String, u32>>")]
    pub bridge_loss_cap_bps: Option<std::collections::BTreeMap<u16, u32>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GenerateMigrationArgs {
    /// Machine to migrate. Omit for the default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The NEW module address (0x…) on the SAME chain.
    pub new_module: String,
    /// Merkle root re-transpiled for the NEW module (0x… bytes32). Omitted:
    /// the root is EXCLUDED from the batch with a loud warning — the old
    /// root is never copied (it may embed the module address).
    pub new_root: Option<String>,
    /// "staged" (default: batch A enable+configure, batch B disable after
    /// verification) or "single" (one atomic batch, disable last).
    pub mode: Option<String>,
    /// Explicit acknowledgments to DROP carried entries (deliberate retirement),
    /// e.g. ["operator:0x…"]. Without an entry here, omitting a carried
    /// operator/guardian refuses generation.
    pub drop: Option<Vec<String>>,
    /// Emit despite functional gaps (each becomes a BLOCKING warning).
    /// Default false: a functionally incomplete batch is REFUSED.
    pub allow_incomplete: Option<bool>,
    /// Part B: carry the old module's root unchanged. Only offered when the
    /// rootfile embeds no module address; the root is read LIVE from the old
    /// module at generation and the batch HARD-REQUIRES fork-proven
    /// accountForPosition + root_matches against the new module.
    pub carry_root: Option<bool>,
    /// With carry_root, when the fork is unavailable: emit anyway with a
    /// BLOCKING warning instead of refusing. A carried root without the
    /// probe is a guess — default false.
    pub allow_unproven_root: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompleteMigrationArgs {
    /// Machine that migrated. Omit for the default context.
    #[serde(rename = "safe")]
    pub machine: Option<String>,
    /// The NEW module address the owner enabled.
    pub new_module: String,
    /// Default true: update config.toml in place (timestamped backup).
    /// false: print the edit for the user to apply manually.
    pub apply_config: Option<bool>,
}

#[tool_router]
impl Service {
    #[tool(
        description = "OPS. Update the host's Orbit binaries from the PREBUILT release artifact — one deterministic command: resolve the newest release (or the chosen `tag`), download for this host's triple, VERIFY the checksum (mismatch = hard abort), check the release it names, atomic swap keeping *.prev, restart services (MCP last — this connection may drop; reconnect and health_check). A `tag` newer than the running version installs directly (a later test release too). Going back — a `tag` older than or equal to the running version, or `rollback` — needs the signature of ONE wallet that controls EVERY Safe set up here (the version is host-wide): the first call changes nothing and answers status needs_owner_signature with signing_link and a one-time `confirm` reference; paste signing_link in chat complete, and only when the owner pastes a signature back call again with the same request, `confirm` and `signature`. A reference alone never runs it. NEVER compiles, never touches a source target/ (building on the appliance caused the 60GB/15-min incident). Artifact missing = clear retry message, never a source fallback. Already on the newest release: refresh the verified bundled skills and docs while preserving the binary rollback copy; Orbit's guides come from get_guide, so a copied orbit-* skill is replaced rather than reloaded."
    )]
    async fn self_update(
        &self,
        Parameters(args): Parameters<SelfUpdateArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.self_update_with(args, crate::host_ops::run_self_update)
            .await
    }
}

/// The updater run itself, injectable so tests never reach the real one.
pub(crate) type UpdateRunner = fn(&[String]) -> std::io::Result<std::process::ExitStatus>;

impl Service {
    pub(crate) async fn self_update_with(
        &self,
        args: SelfUpdateArgs,
        runner: UpdateRunner,
    ) -> Result<CallToolResult, McpError> {
        use crate::update_policy::{AttemptOutcome, Initiator};
        // Every attempt leaves one audit row, refusals included.
        let requested = crate::update_policy::requested_label(
            args.tag.as_deref(),
            args.rollback.unwrap_or(false),
        );
        let refuse = |initiator: Initiator, r: crate::update_policy::UpdateRefusal| {
            self.audit_self_update(initiator, &requested, &AttemptOutcome::Refused(r.code));
            update_refusal(r)
        };
        let request = crate::update_policy::UpdateRequest::from_inputs(
            args.tag.as_deref(),
            args.rollback.unwrap_or(false),
        )
        .map_err(|r| refuse(Initiator::AgentMcp, r))?;
        // Going back runs from chat on the owner's signature (it undoes a control, so a chat reference alone never runs it).
        let (argv, initiator) = if request.needs_owner_yes() {
            #[cfg(feature = "write")]
            {
                use crate::tools::owner_chat_steps::{OwnerAnswer, OwnerSignedStep, refusal};
                // The Orbit version is host-wide: the signer must control every configured Safe, and the Safe list is bound into the signed message.
                let ask = OwnerSignedStep {
                    step: crate::chat_confirm::Step::OrbitVersionBack,
                    safes: crate::tools::owner_chat_steps::configured_safes(&self.settings()),
                    facts: request.owner_yes_binding(),
                    sentence: request.owner_question(),
                    call_again: "self_update with the same request",
                    no_common_owner: crate::tools::owner_chat_steps::VERSION_BACK_NO_COMMON_OWNER,
                    via_reference: false,
                };
                let answer = OwnerAnswer {
                    confirm: args.confirm.as_deref(),
                    signature: args.signature.as_deref(),
                    signer_address: args.signer_address.as_deref(),
                };
                let audit_refused = |code: &'static str| {
                    self.audit_self_update(
                        Initiator::AgentMcp,
                        &requested,
                        &AttemptOutcome::Refused(code),
                    );
                };
                if answer.is_empty() {
                    return match self.ask_owner_signature(&ask).await {
                        Ok(asked) => {
                            audit_refused("needs_owner_signature");
                            Ok(asked)
                        }
                        Err(r) => {
                            audit_refused(r.code);
                            Err(refusal(r))
                        }
                    };
                }
                if let Err(r) = self.redeem_owner_signature(&ask, &answer).await {
                    audit_refused(r.code);
                    return Err(refusal(r));
                }
                let argv = request
                    .script_args(crate::update_policy::Caller::Owner)
                    .map_err(|r| refuse(Initiator::OwnerSignature, r))?;
                (argv, Initiator::OwnerSignature)
            }
            #[cfg(not(feature = "write"))]
            {
                // The read-only build verifies no owner signatures: going back stays the owner's step in a terminal.
                let argv = request
                    .script_args(crate::update_policy::Caller::Agent)
                    .map_err(|r| refuse(Initiator::AgentMcp, r))?;
                (argv, Initiator::AgentMcp)
            }
        } else {
            let argv = request
                .script_args(crate::update_policy::Caller::Agent)
                .map_err(|r| refuse(Initiator::AgentMcp, r))?;
            (argv, Initiator::AgentMcp)
        };
        self.audit_self_update(initiator, &requested, &AttemptOutcome::Started);
        let status = match tokio::task::spawn_blocking(move || runner(&argv)).await {
            Ok(status) => status,
            Err(e) => {
                self.audit_self_update(initiator, &requested, &AttemptOutcome::Failed);
                return Err(McpError::internal_error(
                    crate::redact::scrub(&e.to_string()),
                    None,
                ));
            }
        };
        self.audit_self_update(initiator, &requested, &AttemptOutcome::of_run(&status));
        self_update_answer_for(
            status,
            matches!(request, crate::update_policy::UpdateRequest::Tag(_)),
        )
    }
}

/// One NAV-series point for get_history. A snapshot taken under degraded valuation is not a
/// clean NAV point: it carries `partial: true` and the stored warnings.
pub fn history_point(r: &crate::indexer::SnapshotRow) -> serde_json::Value {
    let positions: Vec<crate::portfolio::PositionEntry> =
        serde_json::from_str(&r.positions_json).unwrap_or_default();
    let pos_map: BTreeMap<String, String> = positions
        .into_iter()
        .map(|p| (p.position_id, p.value))
        .collect();
    let mut point = serde_json::json!({
        "ts": chrono::DateTime::from_timestamp(r.ts_unix, 0)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default(),
        "block": r.block,
        "nav": r.nav,
        "positions": pos_map,
    });
    let warnings: Vec<String> = serde_json::from_str(&r.warnings_json).unwrap_or_default();
    if !warnings.is_empty() {
        point["partial"] = serde_json::Value::Bool(true);
        point["warnings"] = serde_json::json!(warnings);
    }
    point
}

// `router = self.tool_router` is required: rmcp's `#[tool_handler]` defaults to
// `Self::tool_router()`, the read-only router, while this field holds `combined_router()` (read + write tools).
#[tool_handler(router = self.tool_router)]
impl ServerHandler for Service {
    /// The exit for every tool answer: known secrets leave no result, and an error loses every
    /// endpoint too. Written out instead of generated so nothing reaches the agent around it.
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        // A call the parser can't read is answered with every gap at once, through the one Safe identity boundary.
        let known = self.tool_router.get(&request.name).is_some();
        // Every call is a wake: pick up signature returns in the background.
        #[cfg(feature = "write")]
        self.relay_wake();
        #[cfg(feature = "write")]
        self.portal_wake();
        // A paired browser's pause is taken before the agent's call (§4.4).
        #[cfg(feature = "write")]
        self.portal_pause_gate().await;
        // What the wire carries is compact (and a finished setup's status is short unless `detail`); console and internal calls aren't.
        let (tool, args) = (request.name.to_string(), request.arguments.clone());
        compact_result::on_wire(
            &tool,
            args.as_ref(),
            refusal_as_result(
                known,
                for_people(scrub_tool_outcome(
                    // A refusal at a nonce another send holds says which, and how to settle it.
                    // A connected wallet Orbit can't confirm as the user's is never asked money for.
                    crate::onboard::connected_safe::hold_outcome(
                        &self.settings(),
                        &tool,
                        args.as_ref(),
                        self.call_with_identity(request, context).await,
                    )
                    .map_err(held_send_data),
                )),
            ),
        )
    }

    /// Written out so a finished setup lists fewer tools (`tool_groups`); every
    /// tool still answers when called by name.
    async fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ListToolsResult, McpError> {
        let hidden = self.hidden_tools();
        Ok(rmcp::model::ListToolsResult {
            tools: self
                .tool_router
                .list_all()
                .into_iter()
                .filter(|t| !hidden.contains(t.name.as_ref()))
                .collect(),
            meta: None,
            next_cursor: None,
        })
    }

    fn get_info(&self) -> ServerInfo {
        let mut info = ServerInfo::default();
        // listChanged, so a host refreshes a tool catalog it cached from an older Orbit (see `on_initialized`).
        info.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .enable_resources()
            .build();
        // Version + sha from the one shared expression, `crate::BUILD_IDENTITY`. This handshake field
        // is the host's copy; the agent-reachable copy is health_check's `version`, and the two must stay byte-equal.
        info.server_info = Implementation::new("orbit", crate::BUILD_IDENTITY);
        info.instructions = Some(if cfg!(feature = "write") {
            "MCP server for the makinaX operator surface (read-write build). \
             Onboarding is linear: get_onboarding_status.next is the only next. \
             When get_onboarding_status carries protection_note, tell the user that line in plain words first \
             and offer protection_restart as the one step to start protection again. \
             Use onboarding_access and ask_first.choices before record_onboarding_surface; \
             ask once and always allow wizard or chat, including on a VM. If a remote link cannot open, continue in chat with saved progress; do not ask for environment proof. Chat never \
             starts owner-serve or the owner portal. Follow the selected network's \
             capabilities, setup_requirements and proposal_transports returned by \
             get_onboarding_status; preserve the user's complete explicit package selection \
             for the first root. Do not assume another chain's default packages or Safe \
             transaction-service support. Use owner_export when selected; confirm completion \
             from verified on-chain state after owner execution. Reuse or register credentials \
             privately; the access key is free and Orbit sets it up by itself (nothing is paid, nothing to approve). \
             Keep keys and bearer URLs out of chat and logs. In what you tell the owner, leave out transaction hashes, explorer links, block numbers and local page addresses, and relay owner_summary when a tool gives one. Mandate and proposer have MCP \
             tools (present_* / submit_*). \
             Reporting always; execution is mandate-governed: every action is \
             simulate-first (execute_action requires a fresh sim_receipt from \
             simulate_action), the user's mandate caps what can run. Swaps: \
             get_swap_quote → simulate_action → execute_action promptly (quotes \
             expire according to returned expires_in_s). execute_action acts on the live chain \
             by default, authorized by an active owner-signed mandate + a non-dev signer (and \
             execution not paused — set_execution_paused). A practice run on a test copy \
             (target=fork) happens only when Orbit runs in developer mode (--dev); every \
             result says ran_on. \
             Call health_check first to see machines, signer, and gate state. \
             Once setup is done the tool list is shorter: when a tool named by Orbit or a guide isn't in your list or isn't found, open_tools brings its group back. \
             Running on a schedule with no owner replying: get_guide orbit-operations, section \
             \"Running unattended\", says what you keep running yourself, including \
             renew_subscription once a day and agent and guardian gas. \
             Orbit's guides: call get_guide (they match this build and supersede copied orbit-* skills). \
             Reference docs for this version: https://docs.orbit.dialectic.com/0.1.22/llms.txt (fetch single pages, not the whole site; the guides are enough to act)."
                .to_string()
        } else {
            "MCP server for the makinaX operator surface (read-only build). \
             Strictly reporting: no signing capability is compiled in; it cannot \
             execute, rebalance, swap, or move funds. Call health_check first to \
             see machines and data freshness. \
             Orbit's guides: call get_guide (they match this build and supersede copied orbit-* skills). \
             Reference docs for this version: https://docs.orbit.dialectic.com/0.1.22/llms.txt (fetch single pages, not the whole site; the guides are enough to act)."
                .to_string()
        });
        info
    }

    /// Once the host says the session is initialized, tell it once that the tool list changed, so a cached catalog is refreshed.
    async fn on_initialized(&self, context: rmcp::service::NotificationContext<rmcp::RoleServer>) {
        self.inner
            .tool_list_announcement
            .announce(&context.peer)
            .await;
    }

    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, McpError> {
        Ok(crate::guides::list_resources())
    }

    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResult, McpError> {
        crate::guides::read_resource(&request.uri)
    }
}

fn update_refusal(r: crate::update_policy::UpdateRefusal) -> McpError {
    McpError::invalid_request(r.message, Some(serde_json::json!({ "code": r.code })))
}

/// What the agent's `self_update` call may run without the owner's yes: the newest release or a
/// newer chosen one, floored at the running version; going back is refused here, before any script runs.
#[cfg(test)]
pub(crate) fn self_update_plan(args: &SelfUpdateArgs) -> Result<Vec<String>, McpError> {
    self_update_args(args).map_err(update_refusal)
}

#[cfg(test)]
fn self_update_args(
    args: &SelfUpdateArgs,
) -> Result<Vec<String>, crate::update_policy::UpdateRefusal> {
    crate::update_policy::UpdateRequest::from_inputs(
        args.tag.as_deref(),
        args.rollback.unwrap_or(false),
    )
    .and_then(|request| request.script_args(crate::update_policy::Caller::Agent))
}

impl Service {
    /// The audit row for one update attempt through the agent's tool. The read-only build has no audit log.
    fn audit_self_update(
        &self,
        initiator: crate::update_policy::Initiator,
        requested: &str,
        outcome: &crate::update_policy::AttemptOutcome,
    ) {
        #[cfg(feature = "write")]
        crate::update_policy::audit_attempt(&self.pipeline().audit, initiator, requested, outcome);
        #[cfg(not(feature = "write"))]
        let _ = (initiator, requested, outcome);
    }
}

/// `self_update`'s answer from the update's own outcome, separate so its error mapping is tested through the tool exit.
#[cfg(test)]
pub(crate) fn self_update_answer(
    status: std::io::Result<std::process::ExitStatus>,
) -> Result<CallToolResult, McpError> {
    self_update_answer_for(status, false)
}

/// `tag`: a chosen release was asked for, so a refusal below the floor is about that release, not "newest".
pub(crate) fn self_update_answer_for(
    status: std::io::Result<std::process::ExitStatus>,
    tag: bool,
) -> Result<CallToolResult, McpError> {
    let status = status.map_err(|e| match e.kind() {
        std::io::ErrorKind::WouldBlock => McpError::invalid_request(
            crate::update_policy::ALREADY_RUNNING,
            Some(serde_json::json!({ "code": "update_running" })),
        ),
        // Orbit's own refusal, before the updater ran: its sentence says what to do.
        std::io::ErrorKind::Unsupported => McpError::invalid_request(
            crate::redact::scrub(&e.to_string()),
            Some(serde_json::json!({ "code": "cant_update_in_place" })),
        ),
        _ => McpError::internal_error(crate::redact::scrub(&format!("self-update: {e}")), None),
    })?;
    if status.code() == Some(crate::update_policy::LOCKED_EXIT) {
        return Err(McpError::invalid_request(
            crate::update_policy::ALREADY_RUNNING,
            Some(serde_json::json!({ "code": "update_running" })),
        ));
    }
    if status.code() == Some(crate::update_policy::HOMEBREW_EXIT) {
        return Err(McpError::invalid_request(
            crate::update_policy::USE_HOMEBREW,
            Some(serde_json::json!({ "code": "managed_by_homebrew" })),
        ));
    }
    if status.code() == Some(crate::update_policy::NOT_IN_PLACE_EXIT) {
        return Err(McpError::invalid_request(
            crate::update_policy::NOT_IN_PLACE,
            Some(serde_json::json!({ "code": "cant_update_in_place" })),
        ));
    }
    if status.code() == Some(crate::update_policy::DOWNGRADE_EXIT) {
        return Err(McpError::invalid_request(
            if tag {
                crate::update_policy::TAG_NOT_NEWER_INSTALLED
            } else {
                crate::update_policy::NEWEST_IS_OLDER
            },
            Some(
                serde_json::json!({ "code": if tag { "restart_to_load_installed" } else { "owner_step_required" } }),
            ),
        ));
    }
    if status.success() {
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::json!({
                "status": "ok",
                "note": crate::update_policy::UPDATED_NOTE,
                "expected_after_update": crate::update_policy::EXPECTED_AFTER_UPDATE,
                "expected_after_update_rule": crate::update_policy::EXPECTED_AFTER_UPDATE_RULE,
            })
            .to_string(),
        )]))
    } else {
        Err(McpError::internal_error(
            format!(
                "self-update exited with {status} — nothing was swapped unless the output says so; the previous binary is intact"
            ),
            None,
        ))
    }
}

/// At the tool-call exit every string of the answer is scrubbed, except pure hex (hashes,
/// calldata, addresses, signatures) and verbatim payloads recognised by structure
/// (`redact::is_verbatim_payload`: a Safe Transaction Builder file, EIP-712 typed data, or
/// either as JSON text), which are signed or exported as they are. A payload is never rewritten:
/// one that carries a known secret withholds the answer. Results lose the exact known secrets
/// (layer 1); errors lose every endpoint besides (both layers). JSON text is not re-serialized.
pub(crate) fn scrub_tool_outcome(
    outcome: Result<CallToolResult, McpError>,
) -> Result<CallToolResult, McpError> {
    let refuse = |e: crate::redact::PayloadCarriesSecret| {
        crate::redact::payload_secret_found(&e);
        McpError::internal_error(e.sentence(), None)
    };
    match outcome {
        Ok(mut result) => {
            // A tool error returned as a result (`isError`, as the makinax pass-through tools answer) is an error: both layers.
            let scrub: fn(&str) -> String = if result.is_error == Some(true) {
                crate::redact::scrub
            } else {
                crate::redact::known_secrets
            };
            for content in result.content.iter_mut() {
                if let rmcp::model::RawContent::Text(t) = &mut content.raw {
                    t.text = crate::redact::scrub_answer_text(&t.text, scrub).map_err(refuse)?;
                }
            }
            if let Some(v) = result.structured_content.as_mut() {
                crate::redact::scrub_strings(v, scrub).map_err(refuse)?;
            }
            Ok(result)
        }
        Err(mut e) => {
            e.message = crate::redact::scrub(&e.message).into();
            if let Some(data) = e.data.as_mut()
                && let Err(p) = crate::redact::scrub_strings(data, crate::redact::scrub)
            {
                return Err(refuse(p));
            }
            Err(e)
        }
    }
}

/// No answer an agent reads carries the days after the paid period: a plan's end is the end of the
/// period paid for (`crate::onboard::billing_record::for_people`). Only an answer that carries one
/// of those fields is touched; every other text leaves exactly as written.
pub(crate) fn for_people(
    outcome: Result<CallToolResult, McpError>,
) -> Result<CallToolResult, McpError> {
    let mut result = outcome?;
    for content in result.content.iter_mut() {
        if let rmcp::model::RawContent::Text(t) = &mut content.raw
            && let Some(text) = crate::onboard::billing_record::for_people_text(&t.text)
        {
            t.text = text;
        }
    }
    if let Some(v) = result.structured_content.as_mut() {
        crate::onboard::billing_record::for_people(v);
    }
    Ok(result)
}

/// A refusal at a nonce another unresolved send holds gets its `data`: the holding operation and
/// the call that settles it (`writes::nonce_slot::with_data`).
fn held_send_data(e: McpError) -> McpError {
    #[cfg(feature = "write")]
    {
        crate::writes::nonce_slot::with_data(e)
    }
    #[cfg(not(feature = "write"))]
    {
        e
    }
}

/// A known tool's refusal (bad or missing arguments, a request Orbit won't carry out) is a tool
/// result with `isError`, so hosts show it to the agent as the tool's answer: the plain message
/// first, then any `data` as JSON. A call to a tool that doesn't exist, and every other
/// protocol or internal error, stays a JSON-RPC error. Runs after scrubbing.
pub(crate) fn refusal_as_result(
    known_tool: bool,
    outcome: Result<CallToolResult, McpError>,
) -> Result<CallToolResult, McpError> {
    match outcome {
        Err(e)
            if known_tool
                && (e.code == rmcp::model::ErrorCode::INVALID_PARAMS
                    || e.code == rmcp::model::ErrorCode::INVALID_REQUEST) =>
        {
            let mut content = vec![Content::text(e.message.to_string())];
            if let Some(data) = &e.data {
                content.push(Content::text(json_pretty(&serde_json::json!({
                    "refused": e.message,
                    "data": data,
                }))));
            }
            Ok(CallToolResult::error(content))
        }
        other => other,
    }
}

pub(crate) fn json_pretty<T: Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|e| format!("\"<serialization error: {}>\"", e))
}

/// Two selected packages declare different staleness limits for one price source. Orbit does not choose; nothing is prepared.
pub(crate) fn aggregator_conflict_refusal(
    conflicts: &[crate::onboard::AggregatorConflict],
) -> Option<McpError> {
    (!conflicts.is_empty()).then(|| {
        McpError::invalid_params(
            "Two of the selected packages disagree on a price setting, so nothing was prepared. The package's curator needs to publish an update; there is nothing to change on your side.",
            Some(serde_json::json!({
                "code": "package_price_setting_conflict",
                "next_action": "Ask the package's curator for an updated version. Until then, compose again with one of the two packages left out.",
                "conflicts": conflicts,
            })),
        )
    })
}

/// A token argument that takes an address only: the "invalid address `X`: ..." words plus what
/// the field takes, so a symbol passed here gets an answer the agent can act on.
pub(crate) fn parse_token_address(field: &str, s: &str) -> Result<Address, McpError> {
    s.parse().map_err(|e| {
        McpError::invalid_params(
            crate::redact::scrub(&format!(
                "invalid address `{s}`: {e}. `{field}` takes a 0x token address, not a symbol."
            )),
            Some(serde_json::json!({"code": "address_required", "field": field})),
        )
    })
}

fn parse_ts_arg(s: &str) -> Result<i64, McpError> {
    if let Ok(unix) = s.parse::<i64>() {
        return Ok(unix);
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp())
        .map_err(|e| {
            McpError::invalid_params(
                crate::redact::scrub(&format!(
                    "invalid timestamp `{}` (want RFC3339 or unix seconds): {}",
                    s, e
                )),
                None,
            )
        })
}

/// Keep the last snapshot per time bucket. Rows must be ascending by ts.
pub(crate) fn bucket_last(
    rows: Vec<crate::indexer::SnapshotRow>,
    bucket_s: i64,
) -> Vec<crate::indexer::SnapshotRow> {
    let mut out: Vec<crate::indexer::SnapshotRow> = Vec::new();
    for r in rows {
        let b = r.ts_unix.div_euclid(bucket_s);
        match out.last() {
            Some(last) if last.ts_unix.div_euclid(bucket_s) == b => {
                *out.last_mut().unwrap() = r;
            }
            _ => out.push(r),
        }
    }
    out
}

fn parse_kind(s: &str) -> Result<crate::instructions::library::ActionKind, McpError> {
    use crate::instructions::library::ActionKind;
    match s {
        "management" => Ok(ActionKind::Management),
        "accounting" => Ok(ActionKind::Accounting),
        "harvest" => Ok(ActionKind::Harvest),
        "flashloan_management" => Ok(ActionKind::FlashloanManagement),
        other => Err(McpError::invalid_params(
            format!(
                "unknown kind `{}`; expected one of management|accounting|harvest|flashloan_management",
                other
            ),
            None,
        )),
    }
}

/// The mandate-readiness decision table: pure over what the registry and the mode probe
/// reported. The `fix` never prescribes an action the user has already completed:
/// "run propose_global_mandate" is only emitted when nothing (global or per-chain) exists.
#[cfg(feature = "write")]
fn mandate_check_verdict(
    machine: &str,
    schema: crate::policy::g1_runtime::SchemaState,
    per_chain_version: Option<u64>,
    global_version: Option<u64>,
    mode: Option<&str>,
    governing_summary: Option<String>,
) -> crate::setup::Check {
    use crate::policy::g1_runtime::SchemaState;
    use crate::setup::{Check, CheckStatus, Fix, Fixer};
    let req = "mandate_active".to_string();
    let Some(mode) = mode else {
        // Presence is a local fact and does not need the chain: when nothing exists, that is `missing`
        // even with RPC down. Only the mode-dependent validity of an existing document is unknown.
        let present = match (global_version, per_chain_version) {
            (Some(g), _) => format!("G1 v{g} is active"),
            (None, Some(v)) => format!("per-chain mandate v{v} is on disk"),
            (None, None) => {
                return Check {
                    requirement: req,
                    status: CheckStatus::Missing,
                    detail: format!(
                        "no mandate exists for `{machine}` (no G1 document, no per-chain \
                         file) — every write is refused (mandate_required)"
                    ),
                    fix: Some(Fix {
                        owner: Fixer::SafeOwner,
                        action: "run propose_global_mandate (the five-question `profile` is \
                                 the fast path), then present_mandate_for_signing so the owner signs it in chat (or on the owner page)"
                            .to_string(),
                        params: serde_json::json!({ "safe": machine }),
                        where_: "owner page".into(),
                    }),
                    out_of_scope: None,
                };
            }
        };
        return Check {
            requirement: req,
            status: CheckStatus::Unverified,
            detail: format!(
                "could not verify: {present}, but the operating-mode read failed — \
                 mode-dependent validity unknown"
            ),
            fix: None,
            out_of_scope: None,
        };
    };
    if let Some(summary) = governing_summary {
        return Check {
            requirement: req,
            status: CheckStatus::Ok,
            detail: format!("active mandate {summary} — valid for {mode} mode"),
            fix: None,
            out_of_scope: None,
        };
    }
    // Nothing governs; the reason decides the fix, and each branch names a remedy not already done.
    match (schema, global_version, per_chain_version) {
        (
            SchemaState::Mixed {
                on_global: _,
                on_per_chain,
            },
            _,
            _,
        ) => Check {
            requirement: req,
            status: CheckStatus::Missing,
            // A new wallet's setup ran before the owner signed limits that name it. Exits still run.
            detail: format!(
                "The signed limits don't include every wallet yet ({}), so only exits run on \
                 `{machine}` until the owner signs limits that include the new wallet",
                on_per_chain.join(", ")
            ),
            fix: Some(Fix {
                owner: Fixer::SafeOwner,
                action: "Sign limits that include the new wallet. The draft comes from \
                         run_quick_setup or propose_global_mandate {carry_over:true}; the owner \
                         signs it on the owner page or from chat"
                    .to_string(),
                params: serde_json::json!({ "safe": machine }),
                where_: "owner page".into(),
            }),
            out_of_scope: None,
        },
        (_, Some(g), _) => Check {
            requirement: req,
            status: CheckStatus::Missing,
            detail: format!(
                "G1 v{g} is active but does not govern `{machine}` for {mode} mode — the safe \
                 may have been added after activation"
            ),
            fix: Some(Fix {
                owner: Fixer::SafeOwner,
                action: "propose a G1 revision covering this safe, then approve it on the \
                         owner page"
                    .to_string(),
                params: serde_json::json!({ "safe": machine, "global_version": g }),
                where_: "owner page".into(),
            }),
            out_of_scope: None,
        },
        (_, None, Some(v)) => Check {
            requirement: req,
            status: CheckStatus::Missing,
            detail: format!("mandate v{v} on disk is NOT valid for the current {mode} mode"),
            fix: Some(Fix {
                owner: Fixer::SafeOwner,
                action: format!(
                    "re-run the interview for {mode} mode (its review-rail requirements \
                     differ) and have the owner sign the new proposal (present_mandate_for_signing in chat, or on the owner page)"
                ),
                params: serde_json::json!({ "safe": machine, "on_disk_version": v, "operating_mode": mode }),
                where_: "owner page".into(),
            }),
            out_of_scope: None,
        },
        (_, None, None) => Check {
            requirement: req,
            status: CheckStatus::Missing,
            detail: format!(
                "no mandate exists for `{machine}` (no G1 document, no per-chain file) — every \
                 write is refused (mandate_required)"
            ),
            fix: Some(Fix {
                owner: Fixer::SafeOwner,
                action: "run propose_global_mandate (the five-question `profile` is the fast \
                         path), then present_mandate_for_signing so the owner signs it in chat (or on the owner page)"
                    .to_string(),
                params: serde_json::json!({ "safe": machine }),
                where_: "owner page".into(),
            }),
            out_of_scope: None,
        },
    }
}

#[derive(Debug, Serialize)]
struct HealthCheckResp {
    /// The running image's `version+sha` (`crate::BUILD_IDENTITY`), so an agent can tell that a
    /// still-running server serves an old build. The handshake's `serverInfo` carries the same string.
    version: &'static str,
    build: String, // "read-write" | "read-only"
    /// The state folder (keys included) and config file this server loaded, and the environment
    /// variable that chose each, if any.
    paths: crate::settings::ResolvedPaths,
    /// Capabilities that are down, with holder/consequence/remedy (an Observing demotion or a
    /// failed owner-endpoint bind). Empty means nothing known blocking. First in the JSON after the identity fields.
    blocking: Vec<serde_json::Value>,
    /// Orbit's own pause (`set_execution_paused` or the owner's Pause); `null` when it couldn't be
    /// read. A pause also has a `blocking` entry.
    execution_paused: Option<bool>,
    /// Whether the loaded config is the one on disk, and the last reload
    /// (`loaded_digest_matches_disk`, `last_auto_reload_unix`, `last_reload_result`).
    config: serde_json::Value,
    /// Networks whose connection list in the config file was changed outside the approved route and
    /// not used (`chains`, `message`, `next_action`). Absent when there are none; the approved list stays in effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    connections_not_used: Option<serde_json::Value>,
    /// Who acts for this state directory, its pid and its last feed poll.
    instance: serde_json::Value,
    mode: String,
    /// Local-composition readiness: in-process transpiler rev, pinned integrations ref, staged-assets presence.
    compose: crate::compose::transpile::ComposeReadiness,
    #[serde(skip_serializing_if = "Option::is_none")]
    signer: Option<SignerHealth>,
    tenderly_configured: bool,
    tenderly_client_ready: bool,
    /// Anvil binary resolution (fork.anvil_path > bundled stock anvil (Linux write release) > $PATH > ~/.foundry/bin).
    #[serde(skip_serializing_if = "Option::is_none")]
    anvil_path: Option<String>,
    /// The simulator each configured chain would use (write build).
    #[serde(skip_serializing_if = "Option::is_none")]
    fork_backend: Option<Vec<serde_json::Value>>,
    /// The history file's size and unused space, with the sentence that says how to reclaim it. Absent when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    position_database: Option<serde_json::Value>,
    /// Installs from an earlier Orbit not yet checked against the pinned curator ("needs re-check"),
    /// with the next step. Absent when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    packages_needing_recheck: Vec<serde_json::Value>,
    /// Each network's source for modules created from now on and, where Orbit's provider was asked
    /// for but isn't used, why. A wallet that has a module keeps it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    module_sources: Vec<serde_json::Value>,
    /// Operations-by-status + incomplete count and per-service heartbeat ages/staleness.
    reliability: serde_json::Value,
    machines: Vec<MachineHealth>,
    /// How often Orbit checks the accounts, in plain words.
    rpc_usage: serde_json::Value,
    /// Per (Safe, package) feed freshness, judged only against the curator's SLA and the mandate's
    /// L2 tier, and whether this process is the one polling it (`running` | `dead` | `not_this_process`).
    feeds: Vec<serde_json::Value>,
    /// The background renewal check's last decision per Safe, its next check, and the owner notice when a due renewal is blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    renewal: Option<serde_json::Value>,
    /// Per Safe, signed rules that carry a value a new proposal would refuse (`{safe, note}`).
    /// Advisory only: they keep working, and nothing here affects `blocking`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rules_advisories: Vec<serde_json::Value>,
    /// Per HyperEVM Safe the order check has seen: its last result, the owner's "I also trade this
    /// account myself", a notice, and the note when Orbit's main key is still the Hyperliquid
    /// signer. An open alert is in `blocking` too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hyperliquid: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize)]
struct SignerHealth {
    kind: String,
    configured: bool,
    wallet_built: bool,
    operator_address: Option<String>,
    note: String,
}

#[derive(Debug, Serialize)]
struct MachineHealth {
    gas_status: serde_json::Value,
    /// DIA-3421: the last protection wallet move and whether the module lists it yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    guardian_move: Option<serde_json::Value>,
    name: String,
    chain: String,
    rpc_configured: bool,
    /// Number of configured RPC endpoints for this chain (>1 means failover active).
    rpc_endpoint_count: usize,
    /// Can this Safe's connection read its past activity (one small log read from where its catch-up
    /// stands)? `readable` | `refused` | `could_not_check` (a transport error, rate limit or the time
    /// budget) | `stuck` (the sync recorded a range every connection refused; see `past_activity_stuck`)
    /// | `catching_up` (readable, and the record has not yet reached the network's latest block; see
    /// `past_activity_catch_up`; not blocking). Absent with no module or no known starting block.
    #[serde(skip_serializing_if = "Option::is_none")]
    past_activity: Option<&'static str>,
    /// A refused past-activity read that earns a blocking entry (internal).
    #[serde(skip)]
    past_activity_gap: Option<setup_tools::PastActivityGap>,
    /// With `past_activity: "stuck"`, where and since when the activity record is stuck and why
    /// ([`crate::portfolio::history_stale::health_detail`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    past_activity_stuck: Option<serde_json::Value>,
    /// The blocking entry for a stuck Safe (internal).
    #[serde(skip)]
    past_activity_stuck_entry: Option<serde_json::Value>,
    /// With `past_activity: "catching_up"`, how far behind the record is, in plain words
    /// ([`crate::portfolio::history_stale::catch_up_health_detail`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    past_activity_catch_up: Option<serde_json::Value>,
    /// While this Safe's connection keeps refusing the older blocks Orbit searches for USDC
    /// transfers sent before it knew this Safe; not blocking
    /// ([`crate::portfolio::history_stale::older_transfers_health_detail`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    older_transfers: Option<serde_json::Value>,
    /// `not_readable` when this connection reads older activity but not older balances, so
    /// `past_activity: "readable"` and the loss check's note read as two facts. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    past_balances: Option<&'static str>,
    /// `could_not_check` while Orbit could not confirm the block this Safe's module was created at,
    /// so the activity record reads on from where it is (never from a guessed block). Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    history_start: Option<&'static str>,
    /// The configured `deploy_block` differs from the block this Safe's module was created at, as
    /// Orbit's sources agreed on it: `{configured, checked, reading_from, note}`. Reads start from
    /// the lower. Absent when they match or nothing was agreed.
    #[serde(skip_serializing_if = "Option::is_none")]
    history_start_check: Option<serde_json::Value>,
    /// One pinned HyperCore precompile read per configured endpoint at one head block. HyperEVM only.
    #[serde(skip_serializing_if = "Option::is_none")]
    core_precompile_probe: Option<serde_json::Value>,
    dev_rpc_configured: bool,
    /// Execute-time facts-sim backend for this chain: "tenderly" (accelerator, when configured) or
    /// "anvil-fork" (the default). Absent on read-only builds.
    #[serde(skip_serializing_if = "Option::is_none")]
    facts_backend: Option<String>,
    /// Warm-fork observability: last spawn/reset latency (ms) and respawn count for this chain.
    /// Null until the first facts sim.
    #[serde(skip_serializing_if = "Option::is_none")]
    fork: Option<serde_json::Value>,
    /// Active fork-readiness probe: {status: pass|fail|off, latency_ms, error?, cached}. Cached
    /// 300s per chain; disable with `[fork] probe = "off"`. Absent on read-only builds.
    #[serde(skip_serializing_if = "Option::is_none")]
    fork_readiness: Option<serde_json::Value>,
    library_root: Option<String>,
    onchain_root: Option<String>,
    /// `true` | `false` | `"unverifiable"` (RPC failure; never `false` on error).
    root_matches: crate::portfolio::RootMatch,
    /// Is the agent's module enabled on this Safe? `null` means the chain could not be asked (a
    /// failed read); `false` means the Safe was never set up for the agent, which no retry can change.
    module_enabled: Option<bool>,
    /// Set for a Safe that was never set up with Orbit: what that means, in one sentence.
    #[serde(skip_serializing_if = "Option::is_none")]
    never_set_up: Option<&'static str>,
    /// What the live root is, so no surface reads a bare `root_matches: false` as "this Safe is wrong".
    root_state: crate::portfolio::RootState,
    /// The one sentence for `root_state`, so every surface says it the same way.
    root_state_note: &'static str,
    /// Which module selectors resolved on the last snapshot (mode_selector: operatingMode |
    /// lockdownMode | none; cooldown availability). Null until the first successful poll.
    interface_detection: Option<crate::indexer::InterfaceRow>,
}

/// What a capped read keeps back from its re-read for the chain reads after it: one readiness
/// probe's limit (`pending_collect::probe::PROBE_DEADLINE`, 5 s), or a quarter of a short cap.
pub(crate) const READ_TAIL: std::time::Duration = std::time::Duration::from_secs(5);

/// [`READ_TAIL`], for a read with `cap` left.
pub(crate) fn read_tail(cap: std::time::Duration) -> std::time::Duration {
    READ_TAIL.min(cap / 4)
}

/// `work` within `limit` (`None`: no limit); cut off, `fallback`.
pub(crate) async fn within<T>(
    limit: Option<std::time::Duration>,
    work: impl std::future::Future<Output = T>,
    fallback: T,
) -> T {
    match limit {
        None => work.await,
        Some(l) => tokio::time::timeout(l, work).await.unwrap_or(fallback),
    }
}

pub(crate) const MODULE_PENDING_SENTENCE: &str =
    "Your wallet's balances appear once you approve its setup.";

#[derive(Debug, Serialize)]
pub(crate) struct MachineListEntry {
    display_name: Option<String>,
    name: String,
    chain: String,
    /// The EIP-155 id of `chain`, the number every `expected_chain_id` takes. Null for a network Orbit has no id for.
    chain_id: Option<u64>,
    /// Null in the agent's `list_safes` for `init`'s zero placeholder.
    safe: Option<String>,
    /// "No Safe is set up yet." beside a null `safe`.
    #[serde(skip_serializing_if = "Option::is_none")]
    safe_note: Option<&'static str>,
    /// The Safe was connected and Orbit can't confirm it is the user's (`connected_safe`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ownership_not_confirmed: bool,
    /// The Safe is connected but not set up with Orbit (`poller::not_set_up`), from an answered reading of its modules; left out when that isn't known. Never beside `ownership_not_confirmed`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    not_set_up: bool,
    module: String,
    rootfile_source: String,
    action_count: usize,
    library_root: Option<String>,
    default_context: bool,
    /// The module is created by the owner's setup batch and Orbit has not seen it created yet (module reads answer "not yet").
    module_pending_in_owner_batch: bool,
}

#[derive(Debug, Serialize)]
struct ActionListEntry {
    qualified_name: String,
    protocol: String,
    action: String,
    token: String,
    kind: String,
    position_id: String,
    params: Vec<crate::instructions::library::ActionParam>,
    /// A Hyperliquid transfer's amount unit, said beside its params.
    #[serde(skip_serializing_if = "Option::is_none")]
    amount_unit: Option<&'static str>,
    /// A harvest that claims this Safe's rewards (its leaf declares `MerklClaimData`). Orbit fills the claim; the caller passes no params.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    claims_rewards: bool,
}

#[cfg(test)]
mod cc130_liveness_rollup {
    use super::AuditRollup;

    #[test]
    fn diagnostics_distinguish_serving_from_audit_and_partial_evidence() {
        let mut active = rollup(1, 0, 0, 19);
        active.report = serde_json::json!({"layers":{"l1":{"issues":[{"severity":"hard","code":"root_mismatch"},{"severity":"hard","code":"root_mismatch"}]}}});
        let summary = active.health_summary();
        assert_eq!(summary["feed_state"], "serving");
        assert_eq!(summary["audit_state"], "hard_issues");
        assert_eq!(
            summary["reason_codes"],
            serde_json::json!(["root_mismatch"])
        );
        assert!(!active.healthy());
        let mut partial = rollup(0, 0, 0, 0);
        partial.report = serde_json::json!({"verdict":"partially_verified"});
        assert_eq!(
            partial.health_summary()["audit_state"],
            "partially_verified"
        );
        assert_eq!(partial.health_summary()["feed_state"], "not_required");
        assert_eq!(
            rollup(0, 0, 19, 19).health_summary()["feed_state"],
            "unavailable"
        );
        assert_eq!(
            rollup(0, 0, 1, 19).health_summary()["feed_state"],
            "partial"
        );
    }

    fn rollup(hard: usize, warn: usize, uncovered: usize, feed_declared: usize) -> AuditRollup {
        AuditRollup {
            report: serde_json::Value::Null,
            hard,
            warn,
            uncovered,
            feed_declared,
        }
    }

    /// A total feed outage must not read as healthy: all declared positions carry `coverage_missing`
    /// at severity `info`, yet `package_health` reports unhealthy.
    #[test]
    fn a_total_feed_outage_can_never_report_healthy() {
        let outage = rollup(0, 0, 19, 19);
        assert!(
            !outage.healthy(),
            "19 of 19 declared positions uncovered must NOT be healthy — this is the exact \
             reading the persona probe got from the published 0.6.0 build"
        );
        assert!(!outage.serving(), "a feed serving nothing is not serving");
    }

    /// A partial outage is also not healthy: an uncovered position cannot be increased.
    #[test]
    fn a_partial_outage_is_not_healthy_either() {
        let partial = rollup(0, 0, 1, 19);
        assert!(
            !partial.healthy(),
            "18 of 19 served still leaves one position that cannot be increased"
        );
    }

    /// Full coverage and no issues is healthy, and a content-only package (no feed) is not dragged down by coverage.
    #[test]
    fn full_coverage_and_content_only_packages_stay_healthy() {
        assert!(rollup(0, 0, 0, 19).healthy(), "all served, no issues");
        assert!(
            rollup(0, 0, 0, 0).healthy(),
            "a content-only package has no feed to be uncovered by and must not read unhealthy"
        );
    }

    /// Coverage is additional to the issue counts: a hard or warn finding still degrades health on a
    /// fully-served package. A serving feed whose only notes are advisory is healthy, with the notes
    /// listed apart; a real warning beside them still is not.
    #[test]
    fn advisories_never_flip_health() {
        let issue = |code: &str, severity: &str| serde_json::json!({"code": code, "severity": severity, "message": format!("position p1 served with {code}")});
        let mut only_notes = rollup(0, 2, 0, 19);
        only_notes.report = serde_json::json!({"layers": {"l3_feed": {"issues": [
            issue("advisory_field_omitted", "warn"),
            issue("advisory_field_omitted", "warn"),
        ]}}});
        assert!(only_notes.healthy());
        let h = only_notes.health_summary();
        assert_eq!(h["feed_state"], "serving");
        assert_eq!(h["audit_state"], "clear");
        assert_eq!(h["advisories"].as_array().unwrap().len(), 2);
        assert!(h["reason_codes"].as_array().unwrap().is_empty());
        let mut with_warning = rollup(0, 2, 0, 19);
        with_warning.report = serde_json::json!({"layers": {"l3_feed": {"issues": [
            issue("advisory_field_omitted", "warn"),
            issue("item_as_of_unparseable", "warn"),
        ]}}});
        assert!(!with_warning.healthy());
        let h = with_warning.health_summary();
        assert_eq!(h["audit_state"], "warnings");
        assert_eq!(
            h["reason_codes"],
            serde_json::json!(["item_as_of_unparseable"])
        );
        assert_eq!(h["advisories"].as_array().unwrap().len(), 1);
    }

    /// The healthy-case `next` says the check passed, with no hint that the depth was not enough,
    /// and never claims a feed serves when the package declares none.
    #[test]
    fn the_clear_case_next_reads_as_passed_not_as_a_depth_caveat() {
        let served = rollup(0, 0, 0, 19).health_summary();
        assert_eq!(served["audit_state"], "clear");
        assert_eq!(
            served["next"],
            "Feed serving and package check passed. Nothing to act on."
        );
        let no_feed = rollup(0, 0, 0, 0).health_summary();
        assert_eq!(no_feed["next"], "Package check passed. Nothing to act on.");
        for h in [&served, &no_feed] {
            let next = h["next"].as_str().unwrap();
            assert!(!next.contains("audit depth"), "{next}");
            assert!(!next.contains("verified"), "{next}");
        }
        let mut partial = rollup(0, 0, 0, 19);
        partial.report = serde_json::json!({"verdict":"partially_verified"});
        let next = partial.health_summary()["next"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(next.contains("not a failure"), "{next}");
        assert!(!next.contains("not_run"), "{next}");
        // A failed info-severity check keeps the failure wording.
        let mut failed = rollup(0, 0, 0, 19);
        failed.report = serde_json::json!({"verdict":"partially_verified","layers":{"l2_venues":{"issues":[
            {"severity":"info","code":"does_not_compose","detail":"x"}]}}});
        let h = failed.health_summary();
        assert_eq!(h["audit_state"], "partially_verified");
        let next = h["next"].as_str().unwrap();
        assert!(next.contains("A check found a problem"), "{next}");
        assert!(!next.contains("not a failure"), "{next}");
        // An informational note alone does not count as a failure.
        let mut noted = rollup(0, 0, 0, 19);
        noted.report = serde_json::json!({"verdict":"partially_verified","layers":{"l3_feed":{"issues":[
            {"severity":"info","code":"signer_key_rotated","detail":"x"}]}}});
        assert!(
            noted.health_summary()["next"]
                .as_str()
                .unwrap()
                .contains("not a failure")
        );
    }

    #[test]
    fn issue_counts_still_decide_health_when_coverage_is_complete() {
        assert!(!rollup(1, 0, 0, 19).healthy(), "a hard issue is unhealthy");
        assert!(!rollup(0, 1, 0, 19).healthy(), "a warning is unhealthy");
        // `serving` reports coverage only, so a caller can tell a feed outage apart from a package problem.
        assert!(
            rollup(1, 1, 0, 19).serving(),
            "issues are not a coverage failure — `serving` must stay a statement about the feed"
        );
    }
}

#[cfg(test)]
#[path = "portfolio_budget_tests.rs"]
mod portfolio_budget_tests;
#[cfg(test)]
#[path = "portfolio_deadline_tests.rs"]
pub(crate) mod portfolio_deadline_tests;
#[cfg(test)]
pub(crate) use bucket_last as bucket_last_for_tests;
#[cfg(all(test, feature = "write"))]
pub(crate) use protection_tools::{
    HungWatchdogForTest, WATCHDOG_START_WITHIN as WATCHDOG_START_WITHIN_FOR_TEST,
};
#[cfg(test)]
pub(crate) use read_tools::history_notes as history_notes_for_tests;
#[cfg(all(test, feature = "write"))]
#[path = "ref_align_update_tests.rs"]
mod ref_align_update_tests;
#[cfg(test)]
#[path = "refusal_result_tests.rs"]
mod refusal_result_tests;
#[cfg(test)]
#[path = "style_setup_tests.rs"]
mod style_setup_tests;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(all(test, feature = "write"))]
#[path = "watchdog_stopped_tests.rs"]
mod watchdog_stopped_tests;
#[cfg(test)]
mod zz_acceptance_r28_02;
#[cfg(test)]
mod zz_acceptance_r28_02b;
#[cfg(test)]
mod zz_acceptance_r28_06;
#[cfg(test)]
mod zz_acceptance_r28_08;
#[cfg(test)]
mod zz_acceptance_retired;

#[cfg(test)]
mod unknown_field_discipline {
    /// Tool-arg files, read at compile time via `include_str!`.
    const FILES: &[(&str, &str)] = &[
        ("mod.rs", include_str!("mod.rs")),
        ("write_tools.rs", include_str!("write_tools.rs")),
        ("package_tools.rs", include_str!("package_tools.rs")),
        ("onboard_tools.rs", include_str!("onboard_tools.rs")),
        ("migrate_tools.rs", include_str!("migrate_tools.rs")),
        ("read_tools.rs", include_str!("read_tools.rs")),
        ("setup_tools.rs", include_str!("setup_tools.rs")),
        ("compose_tools.rs", include_str!("compose_tools.rs")),
        ("owner_tools.rs", include_str!("owner_tools.rs")),
    ];

    fn missing_deny_unknown(src: &str) -> Vec<String> {
        let mut missing = Vec::new();
        for (idx, _) in src.match_indices("#[derive(") {
            let rest = &src[idx..];
            let Some(close) = rest.find(")]") else {
                continue;
            };
            let derives = &rest["#[derive(".len()..close];
            if !derives.contains("Deserialize") {
                continue;
            }
            let after = &rest[close + 2..];
            let Some(sk) = after.find("struct ") else {
                continue;
            };
            let between = &after[..sk];
            if between.matches('\n').count() > 12 {
                continue;
            }
            let name: String = after[sk + "struct ".len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            if !between.contains("deny_unknown_fields") {
                missing.push(name);
            }
        }
        missing
    }

    /// Every deserializable arg struct denies unknown fields, so a typo'd or stale argument is
    /// refused, not silently dropped. Asserted by scanning the source, so a new struct without the
    /// attribute is caught.
    #[test]
    fn every_deserializable_arg_struct_denies_unknown_fields() {
        let mut missing = Vec::new();
        for (file, src) in FILES {
            for name in missing_deny_unknown(src) {
                missing.push(format!("{file}::{name}"));
            }
        }
        assert!(
            missing.is_empty(),
            "these deserializable arg structs accept unknown fields silently: {missing:?}\n\
             Add `#[serde(deny_unknown_fields)]`. An argument the server does not recognise \
             must be refused loudly — dropping it and running with a default is how a caller \
             ends up believing it constrained an action it did not.",
        );
    }

    /// The guard is worthless if the scan matches nothing.
    #[test]
    fn the_scan_actually_finds_the_arg_structs() {
        let n: usize = FILES
            .iter()
            .map(|(_, src)| src.match_indices("#[serde(deny_unknown_fields)]").count())
            .sum();
        assert!(
            n >= 40,
            "only {n} structs carry deny_unknown_fields — the scan or the file shape changed"
        );
    }
}

#[cfg(test)]
mod cap_override_interface {
    use super::*;

    /// The cap-override field must be discoverable in the published schema: a plain string-to-integer
    /// object, not `patternProperties` with `additionalProperties: false`. Asserted on the schema, not the Rust type.
    #[test]
    fn the_cap_override_is_describable_to_an_agent() {
        for schema in [
            serde_json::to_value(schemars::schema_for!(GenerateOnboardingBatchArgs)).unwrap(),
            serde_json::to_value(schemars::schema_for!(ComposeRootArgs)).unwrap(),
        ] {
            let field = &schema["properties"]["bridge_loss_cap_bps"];
            assert!(!field.is_null(), "field missing entirely: {schema}");
            // A plain string-to-integer object: renderable by any client.
            assert!(
                field["additionalProperties"]["type"] == "integer",
                "the value type must be stated as a plain additionalProperties: {field}"
            );
            assert!(
                field.get("patternProperties").is_none(),
                "patternProperties is what made this undiscoverable: {field}"
            );
            // The description carries an example, since the schema is the only documentation an agent gets.
            let desc = field["description"].as_str().unwrap_or_default();
            assert!(desc.contains("{\"1\": 500}"), "no usable example: {desc}");
        }
    }

    /// A bare scalar is refused, and the refusal names the shape; Orbit does not spread one risk number across every bridge.
    #[test]
    fn a_bare_scalar_is_refused_with_the_map_shape_and_an_example() {
        let err = serde_json::from_value::<GenerateOnboardingBatchArgs>(serde_json::json!({
            "bridge_loss_cap_bps": 500
        }))
        .expect_err("a scalar is not a map");
        let m = err.to_string();
        assert!(m.contains("must be a map"), "{m}");
        assert!(m.contains("{\"1\": 500}"), "the remedy is an example: {m}");
        assert!(
            m.contains("Across"),
            "name a bridge so the id means something: {m}"
        );
        assert!(
            m.contains("every bridge id"),
            "say WHY it is refused rather than guessed: {m}"
        );
    }

    /// The map shape parses, and an unknown bridgeId is refused rather than written to a bridge nothing recognises.
    #[test]
    fn the_map_shape_parses_and_unknown_ids_are_refused() {
        let ok = serde_json::from_value::<GenerateOnboardingBatchArgs>(serde_json::json!({
            "bridge_loss_cap_bps": {"1": 500, "3": 1}
        }))
        .expect("the documented shape must parse");
        let caps = ok.bridge_loss_cap_bps.unwrap();
        assert_eq!(caps.get(&1), Some(&500));
        assert_eq!(caps.get(&3), Some(&1));

        let err = serde_json::from_value::<GenerateOnboardingBatchArgs>(serde_json::json!({
            "bridge_loss_cap_bps": {"9": 500}
        }))
        .expect_err("bridgeId 9 is not a bridge Orbit knows");
        assert!(err.to_string().contains("does not recognise"), "{err}");

        let err = serde_json::from_value::<GenerateOnboardingBatchArgs>(serde_json::json!({
            "bridge_loss_cap_bps": {"1": "500"}
        }))
        .expect_err("bps is a number, not a string");
        assert!(
            err.to_string().contains("whole number of basis points"),
            "{err}"
        );
    }
}

#[cfg(all(test, feature = "write"))]
mod cc160_installed_is_not_composed {
    use super::*;

    fn installed() -> Vec<String> {
        vec!["dialectic/usd-yield".into(), "dialectic/borrow".into()]
    }

    /// Installing a package, then running `compose_root` with no arguments composes everything installed.
    #[test]
    fn compose_root_after_install_does_not_produce_an_empty_caliber() {
        let sel = compose_selection(None, &installed());
        assert_eq!(
            sel.len(),
            2,
            "omitting `add_packages` must compose what the safe has installed"
        );
        assert!(
            sel.iter().all(|p| p.position_ids.is_none()),
            "all positions"
        );
        assert_eq!(sel[0].package_id, "dialectic/usd-yield");
    }

    /// An explicit list is honoured exactly: omitting the argument and passing `[]` are different statements.
    #[test]
    fn an_explicitly_empty_compose_is_still_refused() {
        let sel = compose_selection(Some(vec![]), &installed());
        assert!(
            sel.is_empty(),
            "an explicit empty list is an answer, not an omission — it must not be helpfully \
             replaced with every installed package"
        );
        // The empty result still refuses, naming that this selection was asked for rather than defaulted.
        let msg = empty_caliber_refusal(SelectionSource::Explicit, &installed());
        assert!(msg.contains("the packages you named"), "{msg}");
    }

    /// The refusal names the remedy, and the remedy differs by state: each state is asserted separately.
    #[test]
    fn a_refusal_names_the_flag_and_the_package_that_would_satisfy_it() {
        // A named subset with no positions: `add_packages` is the remedy, since a wider selection can still be tried.
        let named = empty_caliber_refusal(SelectionSource::Explicit, &installed());
        assert!(
            named.contains("add_packages"),
            "names the argument: {named}"
        );
        assert!(
            named.contains("dialectic/usd-yield"),
            "names a real installed package, not a placeholder: {named}"
        );
        assert!(
            named.contains("Omit `add_packages` entirely"),
            "names the cheapest fix first: {named}"
        );

        // The argument was omitted, so every installed package was already composed and still produced
        // nothing: the selection is not the cause and cannot be the remedy.
        let defaulted = empty_caliber_refusal(SelectionSource::Installed, &installed());
        assert!(
            !defaulted.contains("Omit `add_packages`"),
            "this reader already omitted it; repeating it back is a loop with no way out: \
             {defaulted}"
        );
        assert!(
            defaulted.contains("none of them declares a rootable position on this chain"),
            "names the real cause — the packages carry no rootable position here: {defaulted}"
        );
        assert!(
            defaulted.contains("dialectic/usd-yield") && defaulted.contains("dialectic/borrow"),
            "names what WAS composed, so the reader can see the selection was not the problem: \
             {defaulted}"
        );

        // The genuinely-empty case must not invent packages to suggest.
        let none = empty_caliber_refusal(SelectionSource::Installed, &[]);
        assert!(none.contains("install_package"), "{none}");
        assert!(
            !none.contains("add_packages"),
            "with nothing installed, naming the flag sends the reader down a dead end: {none}"
        );
    }
}

/// Whether the acting Safe's snapshot must be read again before an action is judged against it:
/// absent snapshots aside, when it is older than three poll intervals, or when its NAV is not
/// positive (a snapshot from before funding reads NAV 0 and would wrongly refuse an in-limit transfer).
#[cfg(any(test, feature = "write"))]
pub(crate) fn snapshot_needs_refresh(ts_unix: i64, now: i64, interval_s: u64, nav: &str) -> bool {
    let old = (now - ts_unix) > (interval_s as i64) * 3;
    let positive = nav
        .trim()
        .parse::<f64>()
        .is_ok_and(|v| v.is_finite() && v > 0.0);
    old || !positive
}

/// Which governed Safes need a snapshot read so the fleet's 24h spend is not poisoned: governed,
/// run on this computer, and without a recorded accounting scale. Never the whole fleet.
#[cfg(feature = "write")]
pub(crate) fn safes_missing_scale(
    governed: &[String],
    configured: impl Fn(&str) -> bool,
    has_scale: impl Fn(&str) -> bool,
) -> Vec<String> {
    governed
        .iter()
        .filter(|s| configured(s) && !has_scale(s))
        .cloned()
        .collect()
}

#[cfg(test)]
mod nav_refresh_tests {
    /// Only governed, locally configured Safes with no accounting scale are read again.
    #[cfg(feature = "write")]
    #[test]
    fn only_governed_local_safes_without_a_scale_are_refreshed() {
        let governed = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let missing = super::safes_missing_scale(
            &governed,
            |s| s != "c", // c is not run here
            |s| s == "a", // a already has a scale
        );
        assert_eq!(missing, vec!["b".to_string()]);
    }

    /// Setup advice for a stale snapshot names the tool that records one.
    #[test]
    fn stale_snapshot_advice_names_get_portfolio() {
        const GATHER: &str = include_str!("gather.rs");
        let prod = GATHER.split("\n#[cfg(test)]").next().unwrap_or(GATHER);
        assert!(!prod.contains("run refresh_state; a stale snapshot"));
        assert!(prod.contains("call get_portfolio for this Safe with fresh: true"));
    }

    #[test]
    fn a_zero_or_negative_nav_is_always_read_again() {
        use super::snapshot_needs_refresh as f;
        assert!(
            !f(1000, 1010, 60, "12.34"),
            "a recent positive NAV is used as is"
        );
        assert!(f(1000, 1010, 60, "0.00"), "a recent zero NAV is read again");
        assert!(f(1000, 1010, 60, "-1.50"));
        assert!(f(1000, 1010, 60, "not a number"));
        assert!(
            f(1000, 1000 + 181, 60, "12.34"),
            "older than three intervals"
        );
    }
}

#[cfg(test)]
mod feed_supervision_tests {
    use super::*;

    #[test]
    fn a_feed_is_refetched_only_past_its_own_cadence() {
        assert!(feed_needs_refetch(None, 1_000, 300), "never fetched");
        assert!(!feed_needs_refetch(Some(800), 1_000, 300), "within feed_s");
        assert!(
            feed_needs_refetch(Some(600), 1_000, 300),
            "older than feed_s"
        );
    }

    /// A dead poller's data is never "usable here", and once older than the package's own feed_s it
    /// is stale even with no curator SLA and no mandate L2 (always so on read-only).
    #[test]
    fn a_dead_poller_is_never_usable_and_goes_stale_past_its_cadence() {
        let poll = crate::packages::FeedPoll {
            severity_s: Some(60),
            feed_s: Some(300),
            max_age_s: None,
        };
        let row = feed_health_row("demo", "pkg/a", Some(100), &poll, None, "dead");
        assert_eq!(row["status"], "fresh", "{row}");
        assert_eq!(row["usable_here"], false, "{row}");
        let row = feed_health_row("demo", "pkg/a", Some(301), &poll, None, "dead");
        assert_eq!(row["status"], "stale", "{row}");
        assert_eq!(row["usable_here"], false, "{row}");
        let row = feed_health_row("demo", "pkg/a", Some(301), &poll, None, "running");
        assert_eq!(
            row["status"], "fresh",
            "a live poller gets one cadence and the seconds a poll takes: {row}"
        );
        assert_eq!(row["usable_here"], true, "{row}");
        let row = feed_health_row("demo", "pkg/a", Some(601), &poll, None, "running");
        assert_eq!(row["status"], "stale", "a whole poll was missed: {row}");
        assert_eq!(row["usable_here"], false, "{row}");
        // No feed_s in the manifest: the poller's own default cadence.
        let no_cadence = crate::packages::FeedPoll::default();
        let row = feed_health_row(
            "demo",
            "pkg/a",
            Some(DEFAULT_FEED_S + 1),
            &no_cadence,
            None,
            "dead",
        );
        assert_eq!(row["status"], "stale", "{row}");
    }

    /// A fresh process whose poller is running over a cache last refreshed 1150 s ago, with no
    /// curator `max_age_s` and the mandate's 7200 s L2. The age is the data's, so a restart over old
    /// data says stale, and the same data a moment younger than two cadences still says fresh.
    #[test]
    fn a_new_process_over_an_old_feed_is_not_called_fresh() {
        let none = crate::packages::FeedPoll::default();
        for age in [1149, 1150] {
            let row = feed_health_row(
                "base-safe",
                "dialectic/borrow",
                Some(age),
                &none,
                Some(7200),
                "running",
            );
            assert_eq!(row["status"], "stale", "{row}");
            assert_eq!(row["usable_here"], false, "{row}");
        }
        let row = feed_health_row(
            "base-safe",
            "dialectic/borrow",
            Some(2 * DEFAULT_FEED_S),
            &none,
            Some(7200),
            "running",
        );
        assert_eq!(row["status"], "fresh", "{row}");
        // Once this process's poll lands the age is small again: fresh.
        let row = feed_health_row(
            "base-safe",
            "dialectic/borrow",
            Some(5),
            &none,
            Some(7200),
            "running",
        );
        assert_eq!(row["status"], "fresh", "{row}");
    }

    /// A fetch time in the future (clock put back after the fetch) is not fresh, whatever the clamped age says.
    #[test]
    fn a_fetch_time_in_the_future_is_not_fresh() {
        assert!(fetched_in_the_future(Some(10_001), 10_000));
        assert!(!fetched_in_the_future(Some(10_000), 10_000));
        assert!(!fetched_in_the_future(Some(5), 10_000));
        assert!(!fetched_in_the_future(None, 10_000));
    }

    /// The inline refetch past feed_s backs off the same way, once per feed_s per feed.
    #[test]
    fn the_inline_refetch_backs_off_to_the_feed_cadence() {
        assert!(
            inline_refetch_due(None, None, 1_000, 300),
            "never fetched, never tried"
        );
        assert!(
            !inline_refetch_due(Some(900), None, 1_000, 300),
            "fresh enough"
        );
        assert!(
            inline_refetch_due(Some(600), None, 1_000, 300),
            "old, never tried"
        );
        assert!(
            !inline_refetch_due(Some(600), Some(800), 1_000, 300),
            "tried within feed_s"
        );
        assert!(
            !inline_refetch_due(None, Some(800), 1_000, 300),
            "outage: tried within feed_s"
        );
        assert!(
            inline_refetch_due(None, Some(600), 1_000, 300),
            "tried, but longer ago"
        );
    }

    #[test]
    fn health_is_judged_only_against_curator_and_mandate_bounds() {
        let poll = crate::packages::FeedPoll {
            severity_s: Some(60),
            feed_s: Some(300),
            max_age_s: Some(900),
        };
        let row = feed_health_row("demo", "pkg/a", Some(400), &poll, Some(3_600), "running");
        assert_eq!(row["status"], "fresh");
        assert_eq!(row["usable_here"], true);
        let row = feed_health_row("demo", "pkg/a", Some(901), &poll, Some(3_600), "running");
        assert_eq!(row["status"], "stale", "past the curator's own SLA");
        let row = feed_health_row("demo", "pkg/a", Some(800), &poll, Some(600), "dead");
        assert_eq!(row["status"], "stale", "past the mandate's L2");
        assert_eq!(row["poller"], "dead");
        let row = feed_health_row("demo", "pkg/a", None, &poll, None, "not_this_process");
        assert_eq!(row["status"], "no_data_here");
        assert_eq!(row["usable_here"], false);
        assert!(!row.to_string().contains("http"), "no endpoint in health");
    }
}
#[cfg(test)]
#[path = "live_signer_tests.rs"]
mod live_signer_tests;

/// A Safe's current owners, read within the owner-read bound; `None` when they can't be read in time.
#[cfg(feature = "write")]
pub(crate) async fn current_safe_owners<P: alloy::providers::Provider<alloy::network::Ethereum>>(
    provider: &P,
    safe: Address,
) -> Option<Vec<Address>> {
    tokio::time::timeout(
        crate::owner::needs_sources::OWNER_READ_TIMEOUT,
        crate::onboard::batch_show::ISafeHeadless::new(safe, provider)
            .getOwners()
            .call(),
    )
    .await
    .ok()
    .and_then(Result::ok)
}

#[cfg(test)]
mod unknown_wallet_tests {
    use super::unknown_wallet_refusal;
    use serde_json::json;

    const WALLETS: [(&str, &str); 3] = [("main", "base"), ("savings", "base"), ("hl", "hyperevm")];

    #[test]
    fn a_network_with_one_wallet_names_it() {
        let e = unknown_wallet_refusal("hyperevm", WALLETS.into_iter());
        assert_eq!(
            e.message,
            "unknown machine `hyperevm`. `hyperevm` names a network. Your wallets on it: hl."
        );
        assert_eq!(e.data.unwrap()["wallets_on_network"], json!(["hl"]));
    }

    #[test]
    fn a_network_with_several_wallets_names_them_all() {
        let e = unknown_wallet_refusal("base", WALLETS.into_iter());
        assert_eq!(
            e.message,
            "unknown machine `base`. `base` names a network. Your wallets on it: main, savings."
        );
        let data = e.data.unwrap();
        assert_eq!(data["wallets_on_network"], json!(["main", "savings"]));
        assert!(!data.to_string().contains("0x"), "names only, no addresses");
    }

    #[test]
    fn a_network_with_no_wallet_says_so() {
        let e = unknown_wallet_refusal("mainnet", WALLETS.into_iter());
        assert_eq!(
            e.message,
            "unknown machine `mainnet`. `mainnet` names a network, and no wallet is set up on it."
        );
        assert_eq!(e.data.unwrap()["wallets_on_network"], json!([]));
    }

    #[test]
    fn a_name_that_is_no_network_is_refused_as_before() {
        let e = unknown_wallet_refusal("mian", WALLETS.into_iter());
        assert_eq!(
            e.message,
            "unknown machine `mian`. Pass a configured Safe name from the choices below."
        );
        assert!(e.data.unwrap().get("wallets_on_network").is_none());
    }
}
