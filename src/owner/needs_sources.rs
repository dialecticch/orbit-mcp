//! The rest of Needs you, from records Orbit already holds: a renewal that
//! needs attention, a Safe whose past-activity record is stuck, and wallets
//! to confirm. Protection and gas come from each Safe's setup status, which
//! the page reads itself.

use serde_json::json;

use super::needs_you::NeedItem;
use super::onchain_pause::network_name;
use crate::pipeline::PipelineCtx;

fn item(
    id: String,
    title: String,
    detail: &str,
    network: Option<String>,
    open: &'static str,
    safe: Option<String>,
    since: i64,
) -> NeedItem {
    NeedItem {
        title_at: None,
        sign_return: None,
        id,
        kind: "notice",
        title,
        detail: Some(detail.to_string()),
        network,
        since,
        review: None,
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: Some(open),
        open_safe: safe,
        technical: json!({}),
    }
}

/// A due renewal that needs the owner, one line for the plan.
pub fn renewal(
    decisions: &std::collections::BTreeMap<String, (Option<String>, i64)>,
) -> Vec<NeedItem> {
    renewal_with_cause(
        &decisions
            .iter()
            .map(|(safe, (n, at))| (safe.clone(), (n.clone(), *at, String::new())))
            .collect(),
    )
}

/// [`renewal`], with the decision's status (`no_consent`, `funds_short`, …)
/// kept in the item's `technical.cause`, so Billing can tell a stale "renewal
/// isn't turned on" from a notice about something else.
fn renewal_with_cause(
    decisions: &std::collections::BTreeMap<String, (Option<String>, i64, String)>,
) -> Vec<NeedItem> {
    let mut notices: Vec<(&str, i64, &str)> = decisions
        .values()
        .filter_map(|(n, at, cause)| n.as_deref().map(|n| (n, *at, cause.as_str())))
        .collect();
    notices.sort();
    notices.dedup_by(|a, b| a.0 == b.0);
    notices
        .into_iter()
        .enumerate()
        .map(|(i, (notice, at, cause))| {
            let mut it = item(
                format!("renewal:{i}"),
                "Your plan needs you".into(),
                notice,
                None,
                "billing",
                None,
                at,
            );
            if !cause.is_empty() {
                it.technical = json!({"cause": cause});
            }
            it
        })
        .collect()
}

/// "Your plan has a new layout", once per Safe that still has a
/// retired package installed, while a retirement date is set.
pub fn layout_from_ctx(ctx: &PipelineCtx, now: i64) -> Vec<NeedItem> {
    let Some(date) = crate::onboard::layer_migration::retirement_date(&ctx.settings) else {
        return Vec::new();
    };
    let registry = crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir());
    ctx.settings
        .machines
        .iter()
        .filter_map(|(machine, cfg)| {
            let ids: Vec<String> = registry
                .list(machine)
                .ok()?
                .into_iter()
                .map(|p| p.package_id)
                .collect();
            crate::onboard::layer_migration::notice(machine, &cfg.chain, &ids, date, now)
        })
        .collect()
}

pub fn renewal_from_state(state: &std::path::Path) -> Vec<NeedItem> {
    renewal_from_state_with(state, |_| false)
}

/// The saved decisions, read the same way as Billing's "Renew automatically"
/// toggle. A Safe whose signed renewal is on (`renewal_on`) drops a saved
/// "renewal isn't turned on" decision; any other notice stays until the next
/// check clears it.
pub fn renewal_from_state_with(
    state: &std::path::Path,
    renewal_on: impl Fn(&str) -> bool,
) -> Vec<NeedItem> {
    let watch = crate::tools::renewal_watch::load(state);
    let decisions = watch
        .safes
        .iter()
        .filter(|(safe, d)| !(d.status == "no_consent" && renewal_on(safe)))
        .map(|(safe, d)| {
            (
                safe.clone(),
                (d.owner_notice.clone(), d.at_unix, d.status.clone()),
            )
        })
        .collect();
    renewal_with_cause(&decisions)
}

/// The activity record of one Safe stopped at a gap in its connection.
pub fn stuck(machine: &str, chain: &str, since_unix: i64) -> NeedItem {
    let network = network_name(chain);
    item(
        format!("stuck:{machine}"),
        format!("Orbit’s record of past activity on {network} is behind"),
        "Balances and positions are up to date. A network connection that keeps older activity fixes this.",
        Some(crate::kit_chain::canonicalize(chain)),
        "connections",
        Some(machine.to_string()),
        since_unix,
    )
}

pub fn stuck_from_store(ctx: &PipelineCtx) -> Vec<NeedItem> {
    let Ok(store) = ctx.indexer.lock() else {
        return Vec::new();
    };
    ctx.settings
        .machines
        .iter()
        .filter_map(|(m, cfg)| {
            crate::indexer::sync_stuck::current(&store, m)
                .map(|r| stuck(m, &cfg.chain, r.since_unix))
        })
        .collect()
}

/// A transfer the destination says it received, whose arrival Orbit can't look up because the
/// connection there doesn't keep activity that old.
pub fn arrival_refused(op: &str, machine: &str, p: &crate::bridges::PendingBridge) -> NeedItem {
    let network = network_name(&p.dest_chain);
    let amount = crate::bridges::tracking::amount_for_humans(&p.input_amount, Some(6));
    item(
        format!("arrival:{op}"),
        format!("Orbit can’t look up the arrival of {amount} USDC on {network}"),
        "It has been received there. A network connection that keeps older activity lets Orbit complete the record.",
        Some(crate::kit_chain::canonicalize(&p.dest_chain)),
        "connections",
        Some(machine.to_string()),
        p.sent_unix,
    )
}

pub fn arrivals_refused_from_store(ctx: &PipelineCtx) -> Vec<NeedItem> {
    let Ok(store) = ctx.indexer.lock() else {
        return Vec::new();
    };
    arrivals_refused(&store.pending_operations().unwrap_or_default())
}

pub(crate) fn arrivals_refused(ops: &[crate::indexer::store::OperationRow]) -> Vec<NeedItem> {
    ops.iter()
        .filter(|op| op.kind == "bridge")
        .filter_map(|op| {
            let p = crate::bridges::recovery::canonical(op)?;
            crate::bridges::arrival_search_refused(&p)
                .then(|| arrival_refused(&op.id, &op.machine, &p))
        })
        .collect()
}

/// The line under "Approve the connections Orbit uses on {network}".
pub const CONNECTIONS_WAITING: &str =
    "Your wallet hasn’t approved them yet. Open them, save, and approve with your wallet.";

/// F3: a network whose connections wait for the owner's wallet: its Safe arrived without a
/// signature that showed them, or with a list other than the one the owner's signature showed.
pub fn connections(machine: &str, chain: &str, since: i64) -> NeedItem {
    let network = network_name(chain);
    item(
        format!("connections:{}", crate::connections_approved::key(chain)),
        format!("Approve the connections Orbit uses on {network}"),
        CONNECTIONS_WAITING,
        Some(crate::kit_chain::canonicalize(chain)),
        "connections",
        Some(machine.to_string()),
        since,
    )
}

/// F3: one item per network whose connections wait for the owner (see [`connections`]).
pub fn connections_from_settings(ctx: &PipelineCtx, now: i64) -> Vec<NeedItem> {
    let settings = &ctx.settings;
    let waiting = crate::connections_approved::awaiting_owner_ids(settings);
    let mut seen = std::collections::BTreeSet::new();
    settings
        .machines
        .iter()
        .filter(|(_, c)| {
            connections_wait_in(settings, c, &waiting)
                && seen.insert(crate::connections_approved::key(&c.chain))
        })
        .map(|(m, c)| connections(m, &c.chain, now))
        .collect()
}

/// One wallet's network connections wait for the owner's wallet (see [`connections`]).
pub fn connections_wait(
    settings: &crate::settings::Settings,
    cfg: &crate::settings::MachineConfig,
) -> bool {
    connections_wait_in(
        settings,
        cfg,
        &crate::connections_approved::awaiting_owner_ids(settings),
    )
}

fn connections_wait_in(
    settings: &crate::settings::Settings,
    c: &crate::settings::MachineConfig,
    waiting: &[String],
) -> bool {
    if c.safe.is_zero() {
        return false;
    }
    let id = crate::connections_approved::key(&c.chain);
    let saved = crate::owner::rpc_settings::saved_list(settings, &c.chain);
    let differs = saved.as_deref().is_some_and(|saved| {
        crate::connections_approved::differs_from_approved(settings, &c.chain, saved)
    });
    waiting.contains(&id) || differs
}

/// The wallets that control this Safe are not the confirmed record:
/// they changed (`changed`), or none was recorded yet.
pub fn wallets(machine: &str, chain: &str, changed: bool, now: i64) -> NeedItem {
    let network = network_name(chain);
    item(
        format!("wallets:{machine}"),
        format!("Confirm the approval keys that control your wallet on {network}"),
        if changed {
            "They changed since you last confirmed them. Orbit checks them before it prepares anything for you to sign."
        } else {
            "Orbit hasn’t recorded them yet. It checks them before it prepares anything for you to sign."
        },
        Some(crate::kit_chain::canonicalize(chain)),
        "wallets",
        Some(machine.to_string()),
        now,
    )
}

/// How long a wallet check is reused (about 5 min).
pub const WALLET_CHECK_TTL_S: i64 = 300;

/// A check that couldn't be made: `safe` is the wallet's name, empty when it has none here.
#[derive(Clone, Debug, PartialEq)]
pub struct Unread {
    pub safe: String,
    pub address: String,
    pub chain: String,
    /// `setup`, `plan`, `wallet` (who controls it) or `earlier_address`.
    pub what: &'static str,
}

/// Items and the checks behind them that couldn't be made.
#[derive(Clone, Debug, Default)]
pub struct Listed {
    pub items: Vec<NeedItem>,
    pub unread: Vec<Unread>,
}

impl From<Vec<NeedItem>> for Listed {
    fn from(items: Vec<NeedItem>) -> Self {
        Self {
            items,
            unread: Vec::new(),
        }
    }
}

impl Listed {
    fn of(checks: Vec<Result<Option<NeedItem>, Unread>>) -> Self {
        let mut out = Self::default();
        for check in checks {
            match check {
                Ok(item) => out.items.extend(item),
                Err(unread) => out.unread.push(unread),
            }
        }
        out
    }

    pub fn extend(&mut self, other: Self) {
        self.items.extend(other.items);
        self.unread.extend(other.unread);
    }
}

type WalletCache = std::sync::Mutex<Option<(i64, String, Listed)>>;
static WALLET_CACHE: std::sync::OnceLock<WalletCache> = std::sync::OnceLock::new();

/// A cached answer is reused while it is younger than the TTL and was taken
/// for the same Safes.
pub fn cache_fresh(taken_at: i64, now: i64, key: &str, current_key: &str) -> bool {
    key == current_key && now >= taken_at && now - taken_at < WALLET_CHECK_TTL_S
}

fn safes_key(ctx: &PipelineCtx) -> String {
    ctx.settings
        .machines
        .iter()
        .map(|(n, c)| format!("{n}:{}:{:?}", c.chain, c.safe))
        .collect::<Vec<_>>()
        .join("|")
}

/// [`wallets_read`], reused for [`WALLET_CHECK_TTL_S`] when every wallet was read: Home asks every
/// 30 s, and a check that failed is made again.
pub async fn wallets_live(ctx: &PipelineCtx, now: i64) -> Listed {
    let key = safes_key(ctx);
    let cache = WALLET_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((at, k, items)) = guard.as_ref()
        && cache_fresh(*at, now, k, &key)
    {
        return items.clone();
    }
    let read = wallets_read(ctx, now).await;
    if read.unread.is_empty()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((now, key, read.clone()));
    }
    read
}

/// How long one Safe's owner read (or one earlier
/// address's money check) may take on Home. One that doesn't answer in time
/// is unread, like one that fails.
pub const OWNER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// One owners-and-threshold read per Safe, judged against its record. A read
/// that fails or doesn't answer in time is unread, never "confirm". The Safes
/// are read together, not one after another.
pub async fn wallets_read(ctx: &PipelineCtx, now: i64) -> Listed {
    use crate::onboard::owner_pin;
    let state = ctx.settings.state_dir();
    let reads = ctx.settings.machines.iter().filter_map(|(name, cfg)| {
        if cfg.safe.is_zero() || cfg.module.is_zero() {
            return None;
        }
        let state = &state;
        Some(async move {
            let unread = || Unread {
                safe: name.clone(),
                address: cfg.safe.to_checksum(None),
                chain: cfg.chain.clone(),
                what: "wallet",
            };
            let (Ok(provider), Some(chain_id)) = (
                ctx.providers.get(&cfg.chain),
                crate::chain::chain_id_for(&cfg.chain),
            ) else {
                return Err(unread());
            };
            let Ok(Ok((owners, threshold))) =
                tokio::time::timeout(OWNER_READ_TIMEOUT, owner_pin::read_live(provider, cfg.safe))
                    .await
            else {
                return Err(unread());
            };
            let pin = owner_pin::trusted(
                state,
                &owner_pin::quick_setup_chain_key(&cfg.chain),
                chain_id,
                cfg.safe,
            );
            Ok(match owner_pin::judge(pin, &owners, threshold) {
                Err(owner_pin::PinVerdict::Changed) => Some(wallets(name, &cfg.chain, true, now)),
                Err(owner_pin::PinVerdict::NotRecorded) => {
                    Some(wallets(name, &cfg.chain, false, now))
                }
                _ => None,
            })
        })
    });
    Listed::of(futures::future::join_all(reads).await)
}

/// Money at an address shown earlier for wallets that have since
/// changed. It stays the owner's (only those wallets can ever own that
/// Safe), and this says so under Needs you.
pub fn earlier_address(entry: &crate::onboard::predicted_safe::ShownAddress, now: i64) -> NeedItem {
    let short = |a: &alloy::primitives::Address| {
        let s = format!("{a:?}");
        format!("{}…{}", &s[..6], &s[s.len() - 4..])
    };
    let wallets = entry
        .owners
        .iter()
        .map(short)
        .collect::<Vec<_>>()
        .join(", ");
    item(
        format!("earlier_address:{}:{:?}", entry.chain, entry.address),
        "Money arrived at an earlier address".to_string(),
        &format!(
            "It's controlled by the approval keys you set then ({wallets}). Nothing is lost: that wallet can \
             still be created for those approval keys."
        ),
        Some(network_name(&entry.chain).to_string()),
        "settings",
        None,
        now,
    )
}

type EarlierCache = std::sync::Mutex<Option<(i64, Listed)>>;
static EARLIER_CACHE: std::sync::OnceLock<EarlierCache> = std::sync::OnceLock::new();

/// The earlier addresses with money at them, reused for
/// [`WALLET_CHECK_TTL_S`] like the wallet checks.
pub async fn earlier_addresses_live(ctx: &PipelineCtx, now: i64) -> Listed {
    let cache = EARLIER_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((at, items)) = guard.as_ref()
        && now >= *at
        && now - *at < WALLET_CHECK_TTL_S
    {
        return items.clone();
    }
    let read = earlier_addresses_read(ctx, now).await;
    if read.unread.is_empty()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((now, read.clone()));
    }
    read
}

/// Every shown address that isn't for the current wallets, checked for
/// money. A read that fails leaves that address unread, and so does the record
/// of them when it can't be read.
pub async fn earlier_addresses_read(ctx: &PipelineCtx, now: i64) -> Listed {
    let state = ctx.settings.state_dir();
    let unread = |address: String, chain: &str| Unread {
        safe: String::new(),
        address,
        chain: chain.to_string(),
        what: "earlier_address",
    };
    let Ok(all) = crate::onboard::predicted_safe::shown(&state) else {
        return Listed::of(vec![Err(unread(String::new(), ""))]);
    };
    let store = crate::onboard::quick_setup::Store::new(state.join("quick-setup"));
    let checks = all.iter().filter_map(|entry| {
        let current =
            crate::onboard::quick_setup::recorded_seed(&store, &entry.chain, entry.operator)
                .ok()
                .flatten();
        if current.as_ref().is_some_and(|seed| entry.is_for(seed)) {
            return None;
        }
        let failed = unread(entry.address.to_checksum(None), &entry.chain);
        Some(async move {
            let (Ok(provider), Some(chain_id)) = (
                ctx.providers.get(&entry.chain),
                crate::chain::chain_id_for(&entry.chain),
            ) else {
                return Err(failed);
            };
            let there = tokio::time::timeout(
                OWNER_READ_TIMEOUT,
                crate::onboard::predicted_safe::money_may_be_there(
                    provider,
                    chain_id,
                    entry.address,
                ),
            )
            .await;
            match there {
                Ok(Ok(there)) => Ok(there.then(|| earlier_address(entry, now))),
                _ => Err(failed),
            }
        })
    });
    Listed::of(futures::future::join_all(checks).await)
}

#[cfg(test)]
#[path = "needs_sources_tests.rs"]
mod tests;

/// Readiness keys another Needs-you item already shows: the waiting connections and the plan.
const SHOWN_ELSEWHERE: [&str; 2] = ["connections_unapproved", "plan_unpaid"];

/// Where a readiness action's button goes on the page.
fn readiness_open(action: Option<&str>) -> Option<&'static str> {
    match action? {
        "pay_plan" => Some("billing"),
        "open_connections" => Some("connections"),
        "turn_on" | "restart" | "check_again" | "add_fees" => Some("protection"),
        "open_setup" => Some("wallets"),
        _ => None,
    }
}

/// One Needs-you line from the wallets' readiness (`wallet_reads`), only when a wallet was read
/// as not ready. Its title is the readiness item's own words, so a failed or unknown read, or an
/// item without words, adds nothing. An item that blocks trading comes first.
pub fn readiness(wallets: &[serde_json::Value], now: i64) -> Option<NeedItem> {
    let mut best: Option<(&serde_json::Value, &serde_json::Value, &str)> = None;
    for w in wallets {
        if w["readiness"]["ready"].as_bool() != Some(false) || w["never_set_up"] == true {
            continue;
        }
        let Some(list) = w["readiness"]["items"].as_array() else {
            continue;
        };
        for it in list {
            let key = it["key"].as_str().unwrap_or_default();
            if SHOWN_ELSEWHERE.contains(&key) {
                continue;
            }
            let Some(words) = it["words"].as_str().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let blocks = it["blocks_trading"].as_bool() == Some(true);
            let better = match best {
                None => true,
                Some((_, b, _)) => blocks && b["blocks_trading"].as_bool() != Some(true),
            };
            if better {
                best = Some((w, it, words));
            }
        }
    }
    let (w, it, words) = best?;
    let chain = it["chain"].as_str().or_else(|| w["chain"].as_str());
    Some(NeedItem {
        title_at: None,
        sign_return: None,
        id: "readiness".to_string(),
        kind: "notice",
        title: words.to_string(),
        detail: None,
        network: chain.map(crate::kit_chain::canonicalize),
        since: now,
        review: None,
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: readiness_open(it["action"].as_str()),
        open_safe: w["safe"].as_str().map(str::to_string),
        technical: w["readiness"]["items"].clone(),
    })
}

/// The title of the notice for Orbit's Hyperliquid key stopped with no open alert.
pub const HL_KEY_STOPPED_TITLE: &str =
    "Orbit has stopped using its Hyperliquid key for this wallet";
/// The line added when the stop came from an executed removal of Orbit's key.
pub const HL_KEY_REMOVED_LINE: &str =
    "Its key was removed at Hyperliquid; register it again to let Orbit act.";
/// The id of that notice: this prefix and the Safe.
pub const HL_STOPPED_PREFIX: &str = "hyperliquid-stopped:";

/// Orbit's Hyperliquid key is stopped for a HyperEVM wallet and no open alert about orders
/// Orbit didn't send says so: one notice per wallet, opening its Hyperliquid settings, where
/// resuming or removing the key happens with its own checks. Nothing is offered here, since the
/// stop's cause can't tell a safe resume from one that would use a key the owner declined or
/// that Hyperliquid no longer lists. Local files only, no Hyperliquid read.
pub fn hl_key_stopped(
    state: &std::path::Path,
    wallets: &[(String, alloy::primitives::Address, String)],
) -> Vec<NeedItem> {
    use crate::hl_agent::{LocalStop, SIGNER_STOPPED_DETAIL};
    let alerted: std::collections::BTreeSet<_> = crate::hl_monitor::open_alerts(state)
        .into_iter()
        .filter(|(_, w)| !w.foreign.is_empty())
        .map(|(safe, _)| safe)
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = vec![];
    for (machine, safe, chain) in wallets {
        if alerted.contains(safe) || !seen.insert(*safe) {
            continue;
        }
        let stop = LocalStop::for_safe(state, *safe);
        if !stop.engaged() {
            continue;
        }
        let stop_kind = match stop.cause() {
            Some(c) if c.starts_with("removal:") => "removal",
            Some(_) => "stopped",
            None => "unknown",
        };
        let detail = if stop_kind == "removal" {
            format!("{SIGNER_STOPPED_DETAIL} {HL_KEY_REMOVED_LINE}")
        } else {
            SIGNER_STOPPED_DETAIL.to_string()
        };
        let mut need = item(
            format!("{HL_STOPPED_PREFIX}{safe:#x}"),
            HL_KEY_STOPPED_TITLE.into(),
            &detail,
            Some(chain.clone()),
            "hyperliquid",
            Some(machine.clone()),
            stop.since_unix().unwrap_or(0),
        );
        need.technical = json!({"safe": format!("{safe:#x}"), "stop": stop_kind});
        out.push(need);
    }
    out
}

/// The id prefix of the notice that Orbit's Hyperliquid key is gone (no longer listed, or expired).
pub const HL_KEY_GONE_PREFIX: &str = "hyperliquid-key-gone:";

/// Hyperliquid no longer lists Orbit's key for a HyperEVM wallet, or it expired, and the order
/// watch's reads agree on it ([`crate::hl_key_life::gone_life`]: two reads a minute apart, counted
/// only while nothing below holds). One notice per wallet, in the owner notice's own words, opening
/// its Hyperliquid settings, where the key is replaced. Not shown where the status tool leaves the
/// note out ([`crate::hl_key_life::note_quiet`]), nor beside the orders alert, which already says
/// the wallet's positions have no stop from Orbit. Stop-losses waiting on the key get no item of
/// their own. Local files only.
#[cfg(feature = "write")]
pub fn hl_key_gone(
    state: &std::path::Path,
    wallets: &[(String, alloy::primitives::Address, String)],
) -> Vec<NeedItem> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = vec![];
    for (machine, safe, chain) in wallets {
        if !seen.insert(*safe) {
            continue;
        }
        let Some(gone) = crate::hl_key_life::load_gone(state, *safe) else {
            continue;
        };
        // The stopped-key notice (a recorded stop) and the orders alert already say it.
        if crate::hl_agent::LocalStop::for_safe(state, *safe).engaged()
            || crate::hl_monitor::load_watch(state, *safe).is_some_and(|w| !w.foreign.is_empty())
        {
            continue;
        }
        // Orbit's own removal, executed before the agent finalized it: the same notice as after
        // finalize, under the same id, so it is one notice throughout. Nothing is recorded here.
        if crate::hl_key_life::removal_prepared(state, machine, *safe, gone.key)
            && gone.reads >= crate::hl_key_life::GONE_READS
        {
            let mut need = item(
                format!("{HL_STOPPED_PREFIX}{safe:#x}"),
                HL_KEY_STOPPED_TITLE.into(),
                &format!(
                    "{} {HL_KEY_REMOVED_LINE}",
                    crate::hl_agent::SIGNER_STOPPED_DETAIL
                ),
                Some(chain.clone()),
                "hyperliquid",
                Some(machine.clone()),
                i64::try_from(gone.since_ms / 1000).unwrap_or(0),
            );
            need.technical = json!({"safe": format!("{safe:#x}"), "stop": "removal"});
            out.push(need);
            continue;
        }
        let Some(life) = crate::hl_key_life::gone_life(&gone) else {
            continue;
        };
        if crate::hl_key_life::note_quiet(state, machine, *safe) {
            continue;
        }
        let Some(notice) = life.owner_notice() else {
            continue;
        };
        let mut need = item(
            format!("{HL_KEY_GONE_PREFIX}{safe:#x}"),
            notice.title.unwrap_or_default(),
            &notice.text,
            Some(chain.clone()),
            "hyperliquid",
            Some(machine.clone()),
            i64::try_from(gone.since_ms / 1000).unwrap_or(0),
        );
        need.technical = json!({"safe": format!("{safe:#x}"), "key_life": life.code()});
        out.push(need);
    }
    out
}

/// [`hl_key_gone`] for the configured HyperEVM wallets.
#[cfg(feature = "write")]
pub fn hl_key_gone_from_ctx(ctx: &PipelineCtx) -> Vec<NeedItem> {
    hl_key_gone(&ctx.settings.state_dir(), &hl_wallets_of(ctx))
}

/// The configured HyperEVM wallets: (name, Safe, chain).
fn hl_wallets_of(ctx: &PipelineCtx) -> Vec<(String, alloy::primitives::Address, String)> {
    ctx.settings
        .machines
        .iter()
        .filter(|(_, cfg)| crate::chain::chain_id_for(&cfg.chain) == Some(999))
        .map(|(machine, cfg)| {
            (
                machine.clone(),
                cfg.safe,
                crate::kit_chain::canonicalize(&cfg.chain),
            )
        })
        .collect()
}

/// [`hl_key_stopped`] for the configured HyperEVM wallets.
pub fn hl_key_stopped_from_ctx(ctx: &PipelineCtx) -> Vec<NeedItem> {
    hl_key_stopped(&ctx.settings.state_dir(), &hl_wallets_of(ctx))
}

/// Whether the orders alert or the stopped-key notice is showing for this wallet: both already
/// say its positions have no stop-loss from Orbit, so a stop blocked by another order isn't said a
/// second time (#332).
#[cfg(feature = "write")]
pub(crate) fn stop_blocked_said_already(
    state: &std::path::Path,
    safe: alloy::primitives::Address,
) -> bool {
    crate::hl_monitor::open_alerts(state)
        .into_iter()
        .any(|(s, w)| s == safe && !w.foreign.is_empty())
        || crate::hl_agent::LocalStop::for_safe(state, safe).engaged()
}

/// Whether a stop-loss item would only repeat the orders alert or the stopped-key notice showing
/// for its wallet (`said_already`, [`stop_blocked_said_already`]): a stop blocked by another order
/// (#332) or held because Orbit's key is stopped. Any other item still shows.
#[cfg(feature = "write")]
pub(crate) fn said_by_wallet_notice(said_already: bool, state: &str, reason: &str) -> bool {
    said_already
        && state == "waiting"
        && (reason == crate::tools::perp_stops::STOP_ID_IN_USE || reason == "stopped")
}

/// The title every stop-loss item below carries; its text gives only the reason, once.
pub const PERP_STOP_NEED_TITLE: &str = "A stop-loss given with a perp order isn't in place";

/// The text under [`PERP_STOP_NEED_TITLE`] for a stop in this state, or `None` when it needs
/// nothing from the owner. Only the reason: the page shows the title with it.
pub fn perp_stop_need_text(state: &str, reason: &str) -> Option<String> {
    Some(
        match (state, reason) {
            ("stale", _) => "The position was already closed or had turned the other way.",
            ("refused", "profit_side") => {
                "After the fill, its price was on the profit side of your average entry price."
            }
            ("refused", "no_usable_price") => {
                "Orbit couldn't work out a price Hyperliquid accepts."
            }
            ("refused", _) => "Orbit's record of that order doesn't match what was confirmed.",
            ("waiting", "stopped") => {
                "Orbit has stopped using its Hyperliquid key for this wallet."
            }
            // #390: a stop that waits on the owner (the package, a market, Orbit's key) says so for as
            // long as it waits, with what lets Orbit place it. Waits that clear by themselves don't.
            ("waiting", reason) => return waiting_on_owner(reason),
            _ => return None,
        }
        .to_owned(),
    )
}

#[cfg(feature = "write")]
fn waiting_on_owner(reason: &str) -> Option<String> {
    crate::tools::perp_stops::StopBlock::of_waiting(reason).map(|b| b.sent_sentence("this page"))
}

#[cfg(not(feature = "write"))]
fn waiting_on_owner(_reason: &str) -> Option<String> {
    None
}

/// Whether a stop-loss that ended without a stop shows in Needs you: for a week, and never one
/// the person ended themselves (cancel_protection): Activity says that, and nothing is left to do.
#[cfg(feature = "write")]
pub fn not_placed_shown(reason: &str, ended_at_ms: u64, week_ago: u64) -> bool {
    ended_at_ms >= week_ago && reason != crate::tools::perp_stops::ENDED_ON_REQUEST
}

/// A stop-loss given with a perp order that Orbit didn't place, or that waits on the owner's stop
/// switch: one item per order, from the local records only.
#[cfg(feature = "write")]
pub fn perp_stops_from_state(ctx: &PipelineCtx) -> Vec<NeedItem> {
    let state = ctx.settings.state_dir();
    let mut out = vec![];
    for (machine, cfg) in &ctx.settings.machines {
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            continue;
        }
        // The orders alert and the stopped-key notice already say this wallet's positions have no
        // stop from Orbit: neither a stop blocked by another order (#332) nor one held because
        // Orbit's key is stopped is said a second time. It shows again once neither does.
        let said_already = stop_blocked_said_already(&state, cfg.safe);
        for intent in crate::tools::perp_stops::intents(&state, cfg.safe) {
            let reason = intent.reason.as_deref().unwrap_or("");
            if said_by_wallet_notice(said_already, &intent.state, reason) {
                continue;
            }
            let blocked: String;
            // A guarding stop whose resize Hyperliquid refused (#376): said while Orbit retries
            // and after it stopped trying.
            let resize = crate::tools::perp_stops::resize_refused(&intent).and_then(|ended| {
                let p = crate::tools::perp_stops::checked_preview(&state, &intent)?;
                let cover = crate::tools::perp_stops::others_cover(
                    &state,
                    cfg.safe,
                    &intent,
                    &p.coin,
                    p.entry_is_buy,
                );
                Some(crate::tools::perp_stops::resize_refused_sentence(
                    &p.coin, ended, cover,
                ))
            });
            let detail = if let Some(text) = resize {
                blocked = text;
                blocked.as_str()
            } else if intent.state == "waiting"
                && reason == crate::tools::perp_stops::STOP_ID_IN_USE
            {
                blocked = crate::tools::perp_stops::stop_id_in_use_sentence(&state, &intent);
                blocked.as_str()
            } else {
                let Some(detail) = perp_stop_need_text(intent.state.as_str(), reason) else {
                    continue;
                };
                blocked = detail;
                blocked.as_str()
            };
            let since = i64::try_from(intent.created_at_ms / 1000).unwrap_or(0);
            out.push(item(
                format!("perp-stop:{}", intent.intent_id),
                PERP_STOP_NEED_TITLE.into(),
                detail,
                Some(crate::kit_chain::canonicalize(&cfg.chain)),
                "hyperliquid",
                Some(machine.clone()),
                since,
            ));
        }
        // Stop-losses that ended without a stop on the book, for a week after.
        let week_ago = crate::reads::hypercore::now().saturating_sub(7 * 24 * 60 * 60 * 1000);
        let shown: Vec<_> = crate::tools::perp_stops::not_placed(&state, cfg.safe)
            .into_iter()
            .filter(|g| not_placed_shown(&g.reason, g.ended_at_ms, week_ago))
            .collect();
        for gone in &shown {
            let same_market = shown.iter().filter(|g| g.coin == gone.coin).count();
            let mut need = item(
                format!("perp-stop-not-placed:{}", gone.intent_id),
                format!("Your {} stop-loss wasn't placed", gone.coin),
                &crate::tools::perp_stops::not_placed_sentence(&gone.coin, &gone.reason),
                Some(crate::kit_chain::canonicalize(&cfg.chain)),
                "hyperliquid",
                Some(machine.clone()),
                i64::try_from(gone.ended_at_ms / 1000).unwrap_or(0),
            );
            need.title_at = crate::tools::perp_stops::not_placed_title_at(gone, same_market);
            out.push(need);
        }
    }
    out
}
