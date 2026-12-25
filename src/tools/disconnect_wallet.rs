//! `configure_safe` with `disconnect`: a connected wallet this install never set up, and that Orbit
//! can't act for, leaves Orbit's list on this device.
//!
//! Without this step such a wallet can keep a first setup from finishing: the first limits cover
//! every configured Safe, and nobody here may be able to sign for this one; or it holds the name
//! the new wallet needs.
//!
//! What decides is not whose wallet it is, but that taking it out costs nothing: no setup record,
//! no key of this install with a role in it, no limits ever, nothing open. Only a wallet the user
//! confirmed with a signature stays while it has a module. Only its block in the config goes. The
//! record that a Safe was set up here, the approved connections, the wallet's mark and its history
//! stay, so the owner page keeps asking for the owner's signature, and connecting the wallet again
//! is judged and marked as the first time. Nothing is signed or sent.
//!
//! Every condition ([`Refused`]) fails closed: what can't be read refuses. They are checked once
//! without a lock, so a refusal is quick, and again under the locks for setup, sends and config
//! writes, right before the write.

use super::{ConfigureSafeArgs, Service, json_pretty};
use crate::chain::module::{IMakinaXModule, ISafe};
use crate::onboard::{connected_safe, reference_rpc};
use crate::settings::{MachineConfig, Settings};
use alloy::primitives::{Address, U256};
use alloy::providers::Provider as _;
use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, Content},
};
use std::collections::BTreeSet;

/// The network reads of one check, together.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Why a wallet stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// No connected wallet has this address or name.
    NotConnected,
    /// It is connected on more than one network.
    WhichNetwork,
    /// The user confirmed it with a signature, and it has a module.
    Confirmed,
    /// This install set it up, or prepared its permissions.
    SetUpHere,
    /// A key of this Orbit is operator or guardian in its module, controls it, or trades for it.
    OwnKeyHasRole,
    /// Limits are active, or were once.
    Limits,
    /// Something is still open for it.
    InUse(Open),
    /// The settings file isn't the one that is loaded.
    FileChanged,
    /// Something needed for the answer couldn't be read.
    Unreadable,
}

/// What is still open for a wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    Protection,
    StopLoss,
    SafeAppChange,
    SettingsReview,
    Action,
}

impl Refused {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::NotConnected => "wallet_not_connected",
            Self::WhichNetwork => "name_the_network",
            Self::Confirmed => "wallet_is_confirmed",
            Self::SetUpHere => "wallet_was_set_up_here",
            Self::OwnKeyHasRole => "own_key_has_a_role",
            Self::Limits => "limits_exist",
            Self::InUse(_) => "wallet_in_use",
            Self::FileChanged | Self::Unreadable => "could_not_check",
        }
    }

    /// Why, in plain words, without what happened to anything.
    pub(crate) fn words(self) -> &'static str {
        match self {
            Self::NotConnected => {
                "No connected wallet has this address or name. list_safes shows the wallets in Orbit."
            }
            Self::WhichNetwork => {
                "This wallet is connected on more than one network. Name one in `chains`."
            }
            Self::Confirmed => "Orbit knows this wallet as the user's, so it stays in Orbit.",
            Self::SetUpHere => "This wallet was set up with this Orbit, so it stays in Orbit.",
            Self::OwnKeyHasRole => {
                "One of this Orbit's own keys has a role in this wallet, so it stays in Orbit."
            }
            Self::Limits => {
                "This Orbit has limits, or had them before, so a wallet can't be taken out this way."
            }
            Self::InUse(Open::Protection) => {
                "Protection covers this wallet or is being set up for it, so it stays in Orbit."
            }
            Self::InUse(Open::StopLoss) => {
                "A stop-loss is still active for this wallet, so it stays in Orbit."
            }
            Self::InUse(Open::SafeAppChange) => {
                "A change Orbit sent to the Safe app for this wallet is still waiting there, so it stays in Orbit."
            }
            Self::InUse(Open::SettingsReview) => {
                "A review of this wallet's settings is still open, so it stays in Orbit."
            }
            Self::InUse(Open::Action) => {
                "An action or a review for this wallet isn't finished, so it stays in Orbit."
            }
            Self::FileChanged => {
                "Orbit's settings file has changed since Orbit loaded it, so the wallet stays in Orbit for now. Call refresh_state, then try again."
            }
            Self::Unreadable => {
                "Orbit couldn't check everything it needs to before taking this wallet out, so it stays in Orbit. Try again in a few minutes."
            }
        }
    }

    /// `withdrawn`: how many unsigned limits proposals were already withdrawn for this wallet.
    fn error(self, withdrawn: usize) -> McpError {
        let so_far = if withdrawn == 0 {
            "Nothing was changed."
        } else {
            LIMITS_WITHDRAWN
        };
        McpError::invalid_params(
            format!("{} {so_far}", self.words()),
            Some(serde_json::json!({
                "code": self.code(),
                "retry": matches!(self, Self::Unreadable | Self::FileChanged),
                "limits_proposals_withdrawn": withdrawn,
            })),
        )
    }
}

/// Said when a step after the withdrawal failed.
const LIMITS_WITHDRAWN: &str =
    "The limits waiting for a signature were withdrawn, so prepare them again.";

/// The configured wallet the call means: by its full address, or by its name (the lists don't show
/// the address of a wallet Orbit can't confirm).
fn target(
    settings: &Settings,
    args: &ConfigureSafeArgs,
) -> Result<(String, MachineConfig), Refused> {
    let chains: Option<Vec<String>> = args.chains.as_ref().map(|all| {
        all.iter()
            .map(|c| crate::safe_config::config_chain_name(&c.chain, settings))
            .collect()
    });
    let asked = args.safe.trim();
    let address = asked.parse::<Address>().ok();
    let mut found = settings.machines.iter().filter(|(name, m)| {
        !m.safe.is_zero()
            && (address == Some(m.safe) || name.as_str() == asked)
            && chains.as_ref().is_none_or(|c| c.contains(&m.chain))
    });
    match (found.next(), found.next()) {
        (None, _) => Err(Refused::NotConnected),
        (Some(_), Some(_)) => Err(Refused::WhichNetwork),
        (Some((name, cfg)), None) => Ok((name.clone(), cfg.clone())),
    }
}

/// What one connection says about a wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    /// One of this install's keys controls it, or is operator or guardian in a module.
    role: bool,
    /// Orbit's module is enabled on it: the configured one, or another that answers like one.
    module: bool,
    /// The Safe's transaction nonce, when it was asked for.
    nonce: U256,
    /// No Safe is at the address.
    no_safe: bool,
    /// The configured module isn't one of Orbit's.
    no_module: bool,
}

/// Whether the network answered, and what is at the address can't answer this question: it
/// reverts, or nothing there gives an answer. Never a timeout, a limit or another failed read.
fn cannot_answer(e: &alloy::contract::Error) -> bool {
    matches!(e, alloy::contract::Error::ZeroData(..)) || reference_rpc::is_call_revert(e)
}

/// [`Seen`] on this one connection. `Err` when any of it couldn't be read.
async fn seen_on(
    url: &str,
    safe: Address,
    module: Address,
    keys: &BTreeSet<Address>,
    want_nonce: bool,
) -> Result<Seen, ()> {
    let provider = crate::chain::provider_from_endpoints(&[url.to_string()], "reference")
        .map_err(|_| ())?
        .erased();
    let mut seen = Seen {
        role: false,
        module: false,
        nonce: U256::ZERO,
        no_safe: false,
        no_module: false,
    };
    let owners = match ISafe::new(safe, &provider).getOwners().call().await {
        Ok(owners) => owners,
        // An earlier version also saved an address with no Safe at it.
        Err(e) if cannot_answer(&e) => Vec::new(),
        Err(_) => return Err(()),
    };
    seen.no_safe = owners.is_empty();
    if owners.iter().any(|o| keys.contains(o)) {
        seen.role = true;
        return Ok(seen);
    }
    let enabled = if seen.no_safe {
        Vec::new()
    } else {
        crate::onboard::discover::enabled_modules(&provider, safe)
            .await
            .map_err(|_| ())?
    };
    // There may be more: refused as unreadable.
    if enabled.len() >= crate::onboard::discover::MODULE_PAGE {
        return Err(());
    }
    // The configured module is asked also when the Safe has switched it off: it still answers who
    // has a role in it, and it could be switched on again.
    let mut ask: Vec<Address> = enabled.clone();
    if !module.is_zero() && !ask.contains(&module) {
        ask.push(module);
    }
    // With no key at all, the question still tells Orbit's module from another kind.
    let nobody = BTreeSet::from([Address::ZERO]);
    let keys = if keys.is_empty() { &nobody } else { keys };
    for m in ask {
        let contract = IMakinaXModule::new(m, &provider);
        let (mut answered, mut silent) = (false, false);
        for key in keys {
            for answer in [
                contract.isOperator(*key).call().await,
                contract.isGuardian(*key).call().await,
            ] {
                match answer {
                    Ok(true) => {
                        seen.role = true;
                        return Ok(seen);
                    }
                    Ok(false) => answered = true,
                    Err(e) if cannot_answer(&e) => silent = true,
                    Err(_) => return Err(()),
                }
            }
        }
        // Orbit's module answers every question, another contract none of them.
        if answered && silent {
            return Err(());
        }
        seen.module |= answered && enabled.contains(&m);
        seen.no_module |= silent && m == module;
    }
    // Where no Safe is, nothing sent to the Safe app can happen.
    if want_nonce && owners.is_empty() {
        seen.nonce = U256::MAX;
    } else if want_nonce {
        seen.nonce = super::write_tools::ISafeNonce::new(safe, &provider)
            .nonce()
            .call()
            .await
            .map_err(|_| ())?;
    }
    Ok(seen)
}

/// [`seen_on`] over Orbit's own reference connections, never the configured one alone: that may be
/// one the agent supplied. Every reference is asked and at least one has to answer in full. Where
/// they differ, the answer that keeps the wallet counts. That no Safe or no module of Orbit's is
/// there counts only when every reference says so: one that is behind would say it too.
async fn seen(
    cfg: &MachineConfig,
    keys: &BTreeSet<Address>,
    want_nonce: bool,
) -> Result<Seen, Refused> {
    let read = async {
        let answers =
            futures::future::join_all(reference_rpc::endpoints(&cfg.chain).into_iter().map(
                |url| async move { seen_on(&url, cfg.safe, cfg.module, keys, want_nonce).await },
            ))
            .await;
        // Each on its own: one that sees no Safe and one that sees a Safe with another module differ.
        let split = |is: fn(&Seen) -> bool| {
            let says = |a: &Result<Seen, ()>| a.as_ref().is_ok_and(is);
            answers.iter().any(says) && !answers.iter().all(says)
        };
        let role = |a: &Result<Seen, ()>| matches!(a, Ok(seen) if seen.role);
        if (split(|s| s.no_safe) || split(|s| s.no_module)) && !answers.iter().any(role) {
            return Err(Refused::Unreadable);
        }
        answers
            .into_iter()
            .flatten()
            .reduce(|a, b| Seen {
                role: a.role || b.role,
                module: a.module || b.module,
                nonce: a.nonce.min(b.nonce),
                no_safe: a.no_safe || b.no_safe,
                no_module: a.no_module || b.no_module,
            })
            .ok_or(Refused::Unreadable)
    };
    tokio::time::timeout(READ_TIMEOUT, read)
        .await
        .unwrap_or(Err(Refused::Unreadable))
}

/// Whether the watchdog's saved configuration covers this Safe.
fn watched(state: &std::path::Path, name: &str, cfg: &MachineConfig) -> Result<bool, Refused> {
    let path = crate::watchdog_runtime::directory(state).join("watchdog.toml");
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(Refused::Unreadable),
        Ok(_) => {}
    }
    let saved = crate::watchdog_config::read(&path)
        .and_then(|bytes| crate::watchdog_config::parse(&bytes))
        .map_err(|_| Refused::Unreadable)?;
    Ok(saved
        .machines
        .iter()
        .any(|(n, m)| n == name || m.safe == cfg.safe))
}

/// Whether the settings file is byte for byte the one these settings were loaded from.
fn file_is_loaded(settings: &Settings) -> bool {
    settings.loaded_digest.is_some()
        && std::fs::read(settings.config_path())
            .ok()
            .map(|b| crate::settings::config_digest(&b))
            == settings.loaded_digest
}

/// The default wallet once `name` is gone: the only one left that is set up. `None` when the
/// default isn't `name`, or when it isn't clear which one it should be.
fn next_default(settings: &Settings, name: &str) -> Option<String> {
    if settings.default_machine() != Some(name) {
        return None;
    }
    let mut left = settings.machines.iter().filter(|(n, m)| {
        n.as_str() != name && crate::onboard::setup_scope::counts_as_set_up(settings, m)
    });
    match (left.next(), left.next()) {
        (Some((n, _)), None) => Some(n.clone()),
        _ => None,
    }
}

impl Service {
    /// The conditions Orbit's own records answer.
    fn disconnect_records_allow(&self, name: &str, cfg: &MachineConfig) -> Result<(), Refused> {
        let settings = self.settings();
        let ctx = self.pipeline();
        let state = settings.state_dir();
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or(Refused::Unreadable)?;
        // A mark that can't be read.
        if connected_safe::not_confirmed(&settings, name)
            && !connected_safe::mark_stands(&settings, cfg)
        {
            return Err(Refused::Unreadable);
        }
        if connected_safe::set_up_here(&settings, name, cfg).map_err(|_| Refused::Unreadable)? {
            return Err(Refused::SetUpHere);
        }
        if crate::hl_key::has_key_file(&state, cfg.safe).map_err(|_| Refused::Unreadable)? {
            return Err(Refused::OwnKeyHasRole);
        }
        if !self.never_governed() {
            return Err(Refused::Limits);
        }
        if watched(&state, name, cfg)?
            || super::protection_tools::has_plan_for(&state, chain_id, cfg.safe)
                .map_err(|_| Refused::Unreadable)?
        {
            return Err(Refused::InUse(Open::Protection));
        }
        if super::perp_stops::has_open_stop(&state, cfg.safe).map_err(|_| Refused::Unreadable)? {
            return Err(Refused::InUse(Open::StopLoss));
        }
        if crate::owner::module_settings::open_review_for(&ctx, chain_id, cfg.safe)
            .map_err(|_| Refused::Unreadable)?
        {
            return Err(Refused::InUse(Open::SettingsReview));
        }
        let unfinished = ctx
            .indexer
            .lock()
            .map_err(|_| Refused::Unreadable)?
            .has_open_work(name, chrono::Utc::now().timestamp())
            .map_err(|_| Refused::Unreadable)?;
        if unfinished {
            return Err(Refused::InUse(Open::Action));
        }
        Ok(())
    }

    /// Every condition; Orbit's own records again after the network, so they are as fresh as can be.
    /// Returns whether the wallet has Orbit's module now.
    async fn disconnect_allowed(&self, name: &str, cfg: &MachineConfig) -> Result<bool, Refused> {
        // Cheap, and the plain answer for a wallet this step isn't for.
        self.disconnect_records_allow(name, cfg)?;
        let settings = self.settings();
        let state = settings.state_dir();
        let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or(Refused::Unreadable)?;
        let keys =
            crate::held_addresses::HeldAddresses::collect(&settings, self.pipeline().operator)
                .map_err(|_| Refused::Unreadable)?
                .all();
        let sent = super::proposal_journal::unsettled_nonces(&state, chain_id, cfg.safe)
            .map_err(|_| Refused::Unreadable)?;
        let seen = seen(cfg, &keys, !sent.is_empty()).await?;
        if seen.role {
            return Err(Refused::OwnKeyHasRole);
        }
        // A change whose nonce the Safe has used can't happen any more.
        if sent.iter().any(|n| U256::from(*n) >= seen.nonce) {
            return Err(Refused::InUse(Open::SafeAppChange));
        }
        if seen.module
            && crate::onboard::owner_pin::confirmed_by_signature(
                &state, &cfg.chain, chain_id, cfg.safe,
            )
            .map_err(|_| Refused::Unreadable)?
        {
            return Err(Refused::Confirmed);
        }
        self.disconnect_records_allow(name, cfg)?;
        Ok(seen.module)
    }

    /// The unsigned limits proposals that name this wallet: once it is out, nobody could sign them.
    /// One that can't be read refuses.
    fn limits_naming(&self, name: &str) -> Result<Vec<String>, Refused> {
        let ctx = self.pipeline();
        let now = chrono::Utc::now().timestamp();
        let pending = ctx
            .indexer
            .lock()
            .map_err(|_| Refused::Unreadable)?
            .list_proposals(now)
            .map_err(|_| Refused::Unreadable)?;
        let mut naming = Vec::new();
        for p in pending {
            let names_it = if p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
                let doc = crate::policy::global::parse_global(&p.mandate_toml)
                    .map_err(|_| Refused::Unreadable)?;
                doc.mandate.safes.iter().any(|s| s == name)
                    || doc
                        .overlay_scope
                        .as_ref()
                        .is_some_and(|scope| scope.all_bindings().any(|(n, _)| n == name))
            } else {
                p.machine == name
            };
            if names_it {
                naming.push(p.id);
            }
        }
        Ok(naming)
    }

    /// Withdraw them. The number withdrawn, and why it stopped if it did.
    fn withdraw_limits(&self, ids: &[String]) -> (usize, Option<Refused>) {
        let ctx = self.pipeline();
        let now = chrono::Utc::now().timestamp();
        let Ok(store) = ctx.indexer.lock() else {
            return (0, Some(Refused::Unreadable));
        };
        let mut withdrawn = 0;
        for id in ids {
            match store.reject_proposal(id, now) {
                Ok(Some(status)) if status == "rejected" => withdrawn += 1,
                Ok(Some(status)) if status == "expired" => {}
                Ok(_) => return (withdrawn, Some(Refused::Limits)),
                Err(_) => return (withdrawn, Some(Refused::Unreadable)),
            }
        }
        (withdrawn, None)
    }

    /// `configure_safe` with `disconnect`.
    pub(crate) async fn disconnect_wallet(
        &self,
        args: ConfigureSafeArgs,
    ) -> Result<CallToolResult, McpError> {
        if args
            .chains
            .iter()
            .flatten()
            .any(|c| c.rpc.is_some() || c.module.is_some())
        {
            return Err(McpError::invalid_params(
                "With disconnect, `chains` only names the network: leave out `rpc` and `module`. Nothing was changed.",
                Some(serde_json::json!({"code": "network_only"})),
            ));
        }
        let audit = |name: &str, outcome, detail: serde_json::Value| {
            self.pipeline().audit.record(
                "configure_safe",
                name,
                "local",
                outcome,
                &detail.to_string(),
                None,
                None,
                None,
                None,
            );
        };
        let (name, cfg) = target(&self.settings(), &args).map_err(|why| why.error(0))?;
        let shown = connected_safe::short(&cfg.safe.to_checksum(None));
        let stopped = |name: &str, why: Refused, withdrawn: usize| {
            audit(
                name,
                crate::safety::audit_log::AuditOutcome::Refused,
                serde_json::json!({
                    "disconnected": false, "by": "agent", "code": why.code(),
                    "limits_proposals_withdrawn": withdrawn,
                }),
            );
            let mut e = why.error(withdrawn);
            if let Some(data) = e.data.as_mut() {
                data["name"] = serde_json::json!(name);
                data["safe"] = serde_json::json!(shown);
            }
            e
        };
        let refused = |name: &str, why: Refused| stopped(name, why, 0);
        let has_module = self
            .disconnect_allowed(&name, &cfg)
            .await
            .map_err(|why| refused(&name, why))?;
        let network = crate::kit_chain::display_name(&cfg.chain);
        if args.apply_config == Some(false) {
            return Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({
                    "disconnected": false, "can_disconnect": true,
                    "name": name, "safe": shown, "chain": cfg.chain,
                    "can_be_connected_again": has_module,
                    "next": format!("Nothing was changed. Ask the user about the wallet {name} ({shown}) on {network}, and call again without apply_config when they want it out of Orbit on this device."),
                }),
            ))]));
        }

        // The locks in the order every config writer takes them (`config_watch`).
        let _setup = crate::onboard::setup_scope::MUTATION.lock().await;
        let ctx = self.pipeline();
        let _send = ctx.send_lock.lock().await;
        let _gate = ctx
            .send_gate
            .lock()
            .await
            .map_err(|_| refused(&name, Refused::Unreadable))?;
        let config_write = self.config_write_guard().await;
        // The same wallet, still there and still allowed.
        let (again, now) = target(&self.settings(), &args).map_err(|w| refused(&name, w))?;
        if again != name || now.safe != cfg.safe || now.module != cfg.module {
            return Err(refused(&name, Refused::Unreadable));
        }
        let settings = self.settings();
        // What was judged is what is loaded; an edit Orbit hasn't loaded was judged by nobody.
        if !file_is_loaded(&settings) {
            return Err(refused(&name, Refused::FileChanged));
        }
        let has_module = self
            .disconnect_allowed(&name, &cfg)
            .await
            .map_err(|why| refused(&name, why))?;
        // Everything that can refuse comes before the first withdrawal.
        let naming = self
            .limits_naming(&name)
            .map_err(|why| refused(&name, why))?;
        // On record before the wallet goes: taking it out never turns the owner's signature off.
        if crate::owner::owner_signed::set_up_record(&settings) != Ok(true) {
            return Err(refused(&name, Refused::Unreadable));
        }
        let (withdrawn, stop) = self.withdraw_limits(&naming);
        // A proposal signed until just now would show here.
        if let Some(why) = stop.or((!self.never_governed()).then_some(Refused::Limits)) {
            return Err(stopped(&name, why, withdrawn));
        }
        let default = next_default(&settings, &name);
        let backup = crate::safe_config::remove_safe(
            &settings.config_path(),
            &name,
            cfg.safe,
            default.as_deref(),
            settings.loaded_digest.as_deref(),
        )
        .map_err(|_| {
            audit(
                &name,
                crate::safety::audit_log::AuditOutcome::Errored,
                serde_json::json!({"disconnected": false, "by": "agent", "code": "config_not_saved"}),
            );
            let mut words = String::from(
                "Orbit couldn't save its settings file, so the wallet is still in Orbit. Try again.",
            );
            if withdrawn > 0 {
                words.push(' ');
                words.push_str(LIMITS_WITHDRAWN);
            }
            McpError::internal_error(
                words,
                Some(serde_json::json!({
                    "code": "config_not_saved", "retry": true,
                    "limits_proposals_withdrawn": withdrawn,
                })),
            )
        })?;
        let refresh = self.apply_refresh().await;
        drop(config_write);
        audit(
            &name,
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            serde_json::json!({
                "disconnected": true, "by": "agent", "chain": cfg.chain,
                "safe": cfg.safe.to_checksum(None), "backup": backup,
                "limits_proposals_withdrawn": withdrawn,
            }),
        );
        self.record_disconnected(&name, &cfg);
        let loaded = !self.settings().machines.contains_key(&name);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &serde_json::json!({
                "disconnected": true,
                "name": name, "safe": shown, "chain": cfg.chain,
                "limits_proposals_withdrawn": withdrawn,
                "config": {"path": settings.config_path().display().to_string(), "backup": backup},
                "refresh": {"config": refresh["config"], "loaded": loaded},
                "signed": false, "sent": false,
                "can_be_connected_again": has_module,
                "tell_the_user": format!(
                    "The wallet {name} ({shown}) on {network} is no longer in Orbit on this device. The wallet itself didn't change. {}",
                    if has_module {
                        "You can connect it again later."
                    } else {
                        "This version of Orbit can't connect it again while it doesn't have Orbit's module."
                    }
                ),
                "next": if loaded {
                    "Tell the user. If a setup was waiting, read get_onboarding_status and go on with it; limits prepared before are prepared again without this wallet."
                } else {
                    "The settings file is saved but Orbit didn't load it. Restart Orbit, then check list_safes."
                },
            }),
        ))]))
    }

    /// The row the owner sees in Activity. It isn't tied to a configured wallet, so it stays.
    fn record_disconnected(&self, name: &str, cfg: &MachineConfig) {
        let now = chrono::Utc::now();
        let row = crate::indexer::store::OperationRow {
            id: format!(
                "wallet-disconnected-{:x}-{}",
                cfg.safe,
                now.timestamp_micros()
            ),
            machine: name.into(),
            kind: crate::owner::activity_feed::WALLET_DISCONNECTED_KIND.into(),
            status: crate::reliability::status::EXECUTED.into(),
            reason_code: Some(cfg.chain.clone()),
            reason: Some(cfg.safe.to_checksum(None)),
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: now.timestamp(),
            updated_unix: now.timestamp(),
        };
        if let Ok(store) = self.pipeline().indexer.lock()
            && let Err(e) = store.record_operation(&row)
        {
            tracing::warn!(error = %e, "the Activity entry of a disconnected wallet was not saved");
        }
    }
}
