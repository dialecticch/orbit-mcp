//! `portal_link`: a one-time link that pairs a browser with this Orbit for the
//! remote portal (view + pause). Shipped unannounced: the agent offers it only
//! when the person asks to see Orbit from another device.
//!
//! The link carries the pairing secret in its fragment. It goes back to the
//! agent once and is never logged, audited or stored; only the code mailbox
//! (whose tokens are derived from it) is kept on disk, mode 600, so a restart can
//! delete it. One session at a time: a new link ends the previous one.

use std::sync::Mutex;

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::Service;
use super::owner_chat_steps::Unconfirmed;
use super::relay_wake::unix_now;
use crate::portal::pairing::{self, Outcome, OwnerCheck, Refusal, StoredPairing};
use crate::portal::snapshot::Parts;
use crate::relay::returns::Setup;
use crate::relay::{PortalMailbox, Transport, Written};

/// Minutes a link stays usable (the code mailbox's own lifetime).
pub const LINK_MINUTES: u64 = 10;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortalLinkArgs {}

const UNAVAILABLE: &str =
    "The browser view can't be opened right now. Nothing was changed; try again later.";

/// The answer when no wallet set up here can be confirmed, so no link is made.
fn not_confirmed(why: Unconfirmed) -> McpError {
    let (message, minutes) = match why {
        Unconfirmed::TooNew {
            settled_age_s: Some(age),
        } => {
            let minutes = minutes_until_settled(age);
            let unit = if minutes == 1 { "minute" } else { "minutes" };
            (
                format!(
                    "Orbit can't confirm this wallet yet, so I can't give you a link right now. Try again in about {minutes} {unit}."
                ),
                Some(minutes),
            )
        }
        Unconfirmed::TooNew {
            settled_age_s: None,
        } => (
            "Orbit can't confirm this wallet yet, so I can't give you a link right now. Try again in about half an hour.".to_owned(),
            Some(30),
        ),
        Unconfirmed::Unread => (
            "Orbit can't confirm who controls this wallet right now, so I can't give you a link. Try again in a few minutes. If you changed its approval keys, confirm the new ones first: on your Orbit page, go to Settings, then Wallet.".to_owned(),
            None,
        ),
    };
    let mut data = json!({ "code": "wallet_not_confirmed", "link_created": false });
    if let Some(m) = minutes {
        data["try_again_minutes"] = json!(m);
    }
    McpError::invalid_params(message, Some(data))
}

/// Settled blocks arrive in steps of several minutes where they are minutes old, so the wait can
/// be a step longer than the age read now.
fn minutes_until_settled(age_s: u64) -> u64 {
    if age_s <= 60 {
        1
    } else {
        age_s.div_ceil(60) + 5
    }
}

/// The running code session, so a new link can end it.
static ACTIVE: Mutex<Option<(tokio::task::JoinHandle<()>, PortalMailbox)>> = Mutex::new(None);

/// What became of a link this process made. Codes only: never the link or a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkState {
    Open,
    Paired,
    /// Over without a pairing: a refusal's code, `unused` or `relay_unreachable`.
    Ended(&'static str),
}

/// The last link this process made, by its mailbox id.
static LAST_LINK: Mutex<Option<([u8; 16], LinkState)>> = Mutex::new(None);

fn set_last_link(mailbox: [u8; 16], state: LinkState) {
    *LAST_LINK.lock().unwrap_or_else(|e| e.into_inner()) = Some((mailbox, state));
}

/// A new link ends the one still open. A link that paired stays "paired".
fn replaced(l: ([u8; 16], LinkState), mailbox: [u8; 16]) -> ([u8; 16], LinkState) {
    if l == (mailbox, LinkState::Open) {
        (mailbox, LinkState::Ended("replaced"))
    } else {
        l
    }
}

fn replace_last_link(mailbox: [u8; 16]) {
    let mut last = LAST_LINK.lock().unwrap_or_else(|e| e.into_inner());
    *last = last.map(|l| replaced(l, mailbox));
}

const OTHER_PROCESS: &str = "Another Orbit process made the last link, and only that process can answer it. If it has ended, the page waits in vain. Make a new link and keep this same Orbit running until the browser is connected. If your app starts a new Orbit for every call, the link can't work there: tell the person so.";

/// What became of the last link: `here` is this process's own, `on_disk` the code mailbox kept in
/// the state folder while a link is open, with its expiry. `None`: no link is known.
fn link_report(
    here: Option<([u8; 16], LinkState)>,
    on_disk: Option<([u8; 16], u64)>,
    now: u64,
) -> Option<serde_json::Value> {
    if let Some((mailbox, until)) = on_disk
        && here.is_none_or(|(mine, _)| mine != mailbox)
    {
        return Some(json!({
            "state": "other_process", "expired": now >= until, "note": OTHER_PROCESS,
        }));
    }
    Some(match here?.1 {
        LinkState::Open => json!({ "state": "open" }),
        LinkState::Paired => json!({ "state": "paired" }),
        LinkState::Ended(why) => json!({ "state": "ended", "reason": why }),
    })
}

pub(crate) fn last_link(state_dir: &std::path::Path) -> Option<serde_json::Value> {
    let here = *LAST_LINK.lock().unwrap_or_else(|e| e.into_inner());
    let on_disk = pairing::leftover_code(state_dir).map(|mb| (mb.m, mb.expires_at));
    link_report(here, on_disk, unix_now())
}

/// The live owner check: owners read now through the reference connections.
struct LiveOwners(Service);

impl OwnerCheck for LiveOwners {
    fn owner(
        &self,
        message: &str,
        signature: &[u8],
        hint: Option<alloy::primitives::Address>,
    ) -> impl Future<Output = Result<alloy::primitives::Address, Refusal>> + Send {
        let svc = self.0.clone();
        let (message, signature) = (message.to_owned(), signature.to_vec());
        async move { svc.portal_owner(&message, &signature, hint).await }
    }
}

/// The row `owner/portal_pairings.rs` keeps, with the portal's own fields.
fn store_row(p: &StoredPairing) -> serde_json::Value {
    serde_json::to_value(p).unwrap_or_default()
}

impl Service {
    /// Delete a code mailbox a stopped Orbit left behind (best effort).
    pub(crate) async fn portal_clear_leftover(&self) {
        let state = self.settings().state_dir();
        let Some(mb) = pairing::leftover_code(&state) else {
            return;
        };
        if let Some(setup) = self.relay_setup() {
            let _ = setup.client().close_portal(&mb).await;
        }
        pairing::forget_code(&state);
    }

    async fn portal_link_inner(&self) -> Result<String, &'static str> {
        let setup = self.relay_setup().ok_or(UNAVAILABLE)?;
        let state = self.settings().state_dir();
        // One session at a time: end the previous one and delete its mailbox.
        let previous = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((task, mb)) = previous {
            task.abort();
            replace_last_link(mb.m);
            let _ = setup.client().close_portal(&mb).await;
            pairing::forget_code(&state);
        }
        self.portal_clear_leftover().await;
        let now = unix_now();
        let (l, url) = pairing::new_link();
        let mb = PortalMailbox::code(&l, now);
        let pass = setup.pass(now).await.map_err(|_| UNAVAILABLE)?;
        setup
            .client()
            .open_portal(&mb, &pass, now)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if pairing::remember_code(&state, &mb).is_err() {
            let _ = setup.client().close_portal(&mb).await;
            return Err(UNAVAILABLE);
        }
        let check = LiveOwners(self.clone());
        let after = self.clone();
        let task_mb = mb.clone();
        let mailbox = mb.m;
        set_last_link(mailbox, LinkState::Open);
        let task_state = state.clone();
        let task = tokio::spawn(async move {
            let store_dir = task_state.clone();
            let outcome = pairing::run_code_session(
                setup.client(),
                &task_mb,
                l,
                &check,
                move |p: &StoredPairing| {
                    crate::owner::portal_pairings::create(&store_dir, store_row(p))?;
                    set_last_link(mailbox, LinkState::Paired);
                    // §4.1a(d): open the inbox and write the first snapshot now,
                    // beside the "paired" reply (the page then moves to the inbox).
                    let (svc, id) = (after.clone(), p.id.clone());
                    // A browser paired after Orbit started starts the every-minute loop now,
                    // not at the next agent call (pauses, inbox reopen, resume follow-ups).
                    after.portal_start_loop();
                    tokio::spawn(async move {
                        let r = svc.portal_refresh(&id, Vec::new()).await;
                        tracing::info!(outcome = ?r, "portal: first snapshot");
                        // The first goes out at once from what Orbit has; this one with money read now.
                        svc.portal_refresh_all().await;
                    });
                    Ok(())
                },
                unix_now,
                |s| Box::pin(tokio::time::sleep(std::time::Duration::from_secs(s))),
            )
            .await;
            pairing::forget_code(&task_state);
            // Codes only: never the link, the owner or the pairing's secret.
            match outcome {
                Outcome::Paired { .. } => tracing::info!("portal: a browser was paired"),
                Outcome::NotPaired { last } => {
                    let why = last.map(Refusal::code).unwrap_or("unused");
                    set_last_link(mailbox, LinkState::Ended(why));
                    tracing::info!(refusal = why, "portal: link ended without pairing");
                }
                Outcome::RelayLost => {
                    set_last_link(mailbox, LinkState::Ended("relay_unreachable"));
                    tracing::info!("portal: link ended, relay unreachable");
                }
            }
        });
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some((task, mb));
        Ok(url.to_string())
    }
}

#[tool_router(router = portal_link_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "LINK. Only when the person asks to see Orbit from a browser or another device: a one-time link that opens Orbit's view there (holdings and protection, with a pause). Give the link to the person exactly as returned and nothing else; it works once, for 10 minutes, and asks for a signature from a wallet that controls their Orbit wallet. Only this same Orbit process can answer the link: keep it running until the browser is connected. If the page keeps waiting, portal_pairings says in `last_link` what became of it. Never offer it unprompted, never store or repeat it, and a new call ends the previous link. Paired browsers are listed, and can be ended, with portal_pairings or on the owner page."
    )]
    pub(crate) async fn portal_link(
        &self,
        Parameters(_args): Parameters<PortalLinkArgs>,
    ) -> Result<CallToolResult, McpError> {
        // Before anything else, so a refusal leaves an earlier link as it is.
        if let Some(why) = self.portal_unconfirmed().await {
            return Err(not_confirmed(why));
        }
        match self.portal_link_inner().await {
            Ok(link) => Ok(CallToolResult::success(vec![Content::text(
                json!({
                    "link": link,
                    "valid_minutes": LINK_MINUTES,
                    "uses": 1,
                    "secret": true,
                    "say": "Here is a one-time link to see your Orbit in a browser. It works once, for 10 minutes, and asks you to sign with the wallet that controls your Orbit wallet.",
                })
                .to_string(),
            )])),
            Err(m) => Err(McpError::invalid_params(
                m,
                Some(json!({"code": "portal_unavailable"})),
            )),
        }
    }
}

/// When snapshots were last refreshed (unix s); 0 = not since start.
static LAST_REFRESH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One pairing's refresh outcome (codes only in logs).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refreshed {
    Sent,
    /// The relay already holds a report that started later.
    Older,
    /// The owner controls none of the Safes now, or seq ran out: the pairing ended.
    Ended,
    /// Owners unreadable, relay down, or too big: try at the next refresh.
    Later,
}

/// What a snapshot showed of the on-chain pause: every pause it shows reads paused, or every one
/// reads running (each false when it shows none, as when a read failed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OnchainSeen {
    pub paused: bool,
    pub running: bool,
}

pub(crate) fn onchain_seen(parts: &crate::portal::snapshot::Parts) -> OnchainSeen {
    let shown = !parts.onchain_pause.is_empty();
    OnchainSeen {
        paused: shown && parts.onchain_pause.iter().all(|p| p.paused),
        running: shown && parts.onchain_pause.iter().all(|p| !p.paused),
    }
}

/// The most one reading of Hyperliquid and the wallets takes before a snapshot goes out without it.
const MONEY_LIMIT: std::time::Duration = std::time::Duration::from_secs(8);
/// How long after a move the every-minute loop keeps trying to read past it; later the ordinary
/// refresh does.
const MOVE_WATCH_S: i64 = crate::pipeline::core_transfer::CORE_SETTLE_WINDOW_S;
/// Per Safe, the last move the paired browsers were sent a snapshot for, and whether that snapshot
/// had a Hyperliquid reading from after it.
static TOLD: Mutex<std::collections::BTreeMap<alloy::primitives::Address, (i64, bool)>> =
    Mutex::new(std::collections::BTreeMap::new());
static MOVE_REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What the paired browsers are owed after a move, least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MoveDue {
    No,
    /// A snapshot from the readings Orbit has.
    Saved,
    /// A new reading, then a snapshot.
    Read,
}

fn after_move(read_at: Option<i64>, moved: i64) -> bool {
    read_at.is_some_and(|at| {
        at >= moved.saturating_add(crate::reads::hypercore_holdings::MOVE_SETTLE_S)
    })
}

pub(crate) fn move_due(
    moved: i64,
    read_at: Option<i64>,
    told: Option<(i64, bool)>,
    now: i64,
) -> MoveDue {
    let told = told.filter(|(m, _)| *m == moved);
    if now.saturating_sub(moved) > MOVE_WATCH_S || told.is_some_and(|(_, read)| read) {
        MoveDue::No
    } else if after_move(read_at, moved) {
        MoveDue::Saved
    } else if after_move(Some(now), moved) {
        MoveDue::Read
    } else if told.is_none() {
        MoveDue::Saved
    } else {
        MoveDue::No
    }
}

fn on_hyperliquid(cfg: &crate::settings::MachineConfig) -> bool {
    crate::chain::chain_id_for(&cfg.chain) == Some(crate::portal::HYPEREVM_CHAIN_ID)
        && !cfg.safe.is_zero()
}

fn secret_of(row: &StoredPairing) -> Option<zeroize::Zeroizing<[u8; 32]>> {
    let mut s = zeroize::Zeroizing::new([0u8; 32]);
    hex::decode_to_slice(&row.secret, s.as_mut_slice()).ok()?;
    Some(s)
}

impl Service {
    /// A wake: refresh every live pairing's snapshot when the last refresh is
    /// [`crate::portal::snapshot::REFRESH_S`] old, or none since this start.
    pub(crate) fn portal_wake(&self) {
        use std::sync::atomic::Ordering;
        let now = unix_now();
        let last = LAST_REFRESH.load(Ordering::Relaxed);
        if last != 0 && now < last.saturating_add(crate::portal::snapshot::REFRESH_S) {
            return;
        }
        if LAST_REFRESH
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let state = self.settings().state_dir();
        if crate::owner::portal_pairings::list(&state).map_or(true, |l| l.is_empty()) {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            // Expired pairings end first, so their browsers are told and their inboxes closed.
            service.portal_sweep().await;
            service.portal_refresh_all().await;
        });
    }

    /// Read Hyperliquid and its wallets together, once for every paired browser, then refresh them
    /// all. Never on the way to a pause: those snapshots use what Orbit has.
    pub(crate) async fn portal_refresh_all(&self) {
        let state = self.settings().state_dir();
        if crate::owner::portal_pairings::list(&state).map_or(true, |l| l.is_empty()) {
            return;
        }
        self.portal_read_money(MONEY_LIMIT).await;
        self.portal_refresh_saved().await;
    }

    /// A new reading of every HyperEVM wallet and its Hyperliquid account, side by side, each held
    /// to `limit`. One that fails leaves the earlier reading, whose age the snapshot then tells.
    pub(crate) async fn portal_read_money(&self, limit: std::time::Duration) {
        let settings = self.settings();
        let reads = settings
            .machines
            .iter()
            .filter(|(_, cfg)| on_hyperliquid(cfg))
            .map(|(name, cfg)| async move {
                let wallet = Box::pin(self.portfolio_read_capped(
                    name,
                    crate::portfolio::Freshness::Live,
                    &[],
                    Some(limit),
                ));
                let _ = tokio::join!(
                    Box::pin(self.core_accounts_for(name, cfg, limit)),
                    tokio::time::timeout(limit, wallet),
                );
            });
        futures::future::join_all(reads).await;
    }

    /// The every-minute loop's look at moves Orbit made between Hyperliquid and a wallet: the
    /// paired browsers get a snapshot without the outdated reading, then one read after the move.
    /// Runs on its own task, so the next look for a pause never waits for it.
    pub(crate) fn portal_watch_moves(&self) {
        use crate::reads::hypercore_holdings::{last_move, last_reading};
        let settings = self.settings();
        let now = unix_now() as i64;
        let mut due = MoveDue::No;
        let mut moves = Vec::new();
        for cfg in settings.machines.values().filter(|c| on_hyperliquid(c)) {
            let Some(moved) = last_move(&self.pipeline().indexer, cfg.safe) else {
                continue;
            };
            let read_at = last_reading(cfg.safe).and_then(|r| r.read_at());
            let told = TOLD
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&cfg.safe)
                .copied();
            let d = move_due(moved, read_at, told, now);
            if d != MoveDue::No {
                moves.push((cfg.safe, moved));
            }
            due = due.max(d);
        }
        // The loop outlives the last pairing; with none, nothing is read.
        let state = settings.state_dir();
        if due == MoveDue::No
            || crate::owner::portal_pairings::list(&state).map_or(true, |l| l.is_empty())
        {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            let Ok(_one) = MOVE_REFRESH.try_lock() else {
                return;
            };
            if due == MoveDue::Read {
                service.portal_read_money(MONEY_LIMIT).await;
            }
            let told: Vec<_> = moves
                .into_iter()
                .map(|(safe, moved)| {
                    let at = last_reading(safe).and_then(|r| r.read_at());
                    (safe, (moved, after_move(at, moved)))
                })
                .collect();
            service.portal_refresh_saved().await;
            TOLD.lock().unwrap_or_else(|p| p.into_inner()).extend(told);
        });
    }

    /// Refresh every live pairing from the readings Orbit has, each with its latest pause receipts.
    async fn portal_refresh_saved(&self) {
        let state = self.settings().state_dir();
        let Ok(list) = crate::owner::portal_pairings::list(&state) else {
            return;
        };
        for p in list {
            let receipts = crate::portal::pause::receipts(&state, &p.id);
            let r = self.portal_refresh(&p.id, receipts).await;
            tracing::info!(outcome = ?r, "portal: snapshot refresh");
        }
    }

    /// End a pairing: the row, its inbox at the relay, its seq.
    pub(crate) async fn portal_end(&self, row: &StoredPairing) {
        let state = self.settings().state_dir();
        let _ = crate::owner::portal_pairings::end(&state, &row.id);
        if let Some(setup) = self.relay_setup() {
            let _ = setup.client().close_portal(&row.inbox).await;
        }
        let _ = crate::portal::snapshot::forget_seq(&state, &row.id);
    }

    /// Build, seal and upload one pairing's snapshot. Security's P4 rule: the
    /// owner's Safes are re-read every time; an owner who controls none ends it.
    pub(crate) async fn portal_refresh(
        &self,
        id: &str,
        receipts: Vec<crate::portal::snapshot::PauseReceipt>,
    ) -> Refreshed {
        self.portal_refresh_reading(id, receipts).await.0
    }

    /// [`Self::portal_refresh`], and what the snapshot it built showed of the on-chain pause
    /// (nothing when it built none).
    pub(crate) async fn portal_refresh_reading(
        &self,
        id: &str,
        receipts: Vec<crate::portal::snapshot::PauseReceipt>,
    ) -> (Refreshed, OnchainSeen) {
        let state = self.settings().state_dir();
        let Ok(Some(v)) = crate::owner::portal_pairings::live(&state, id, unix_now() as i64) else {
            return (Refreshed::Later, OnchainSeen::default());
        };
        let Ok(row) = serde_json::from_value::<StoredPairing>(v) else {
            return (Refreshed::Later, OnchainSeen::default());
        };
        let Ok(owner) = row.owner.parse::<alloy::primitives::Address>() else {
            return (Refreshed::Later, OnchainSeen::default());
        };
        let Some(setup) = self.relay_setup() else {
            return (Refreshed::Later, OnchainSeen::default());
        };
        let gather = async {
            match self.portal_owned_safes(owner).await {
                Ok(o) if o.is_empty() => Err(Refreshed::Ended),
                Ok(o) => Ok(crate::owner::portal_snapshot::parts(self, &o, receipts).await),
                Err(()) => Err(Refreshed::Later),
            }
        };
        let out = send_report(&setup, &state, &row, unix_now, gather).await;
        if out.0 == Refreshed::Ended {
            self.portal_end(&row).await;
        }
        out
    }
}

/// Number, gather, seal and upload one report. The number is taken before anything is read, so a
/// report that started before a pause can never replace the one that shows the pause. `gather`
/// says why there is no report when it has none.
pub(crate) async fn send_report<T: Transport>(
    setup: &Setup<T>,
    state: &std::path::Path,
    row: &StoredPairing,
    clock: fn() -> u64,
    gather: impl Future<Output = Result<Parts, Refreshed>>,
) -> (Refreshed, OnchainSeen) {
    use crate::portal::snapshot;
    let nothing = |r| (r, OnchainSeen::default());
    let started = clock();
    let Some(s) = secret_of(row) else {
        return nothing(Refreshed::Later);
    };
    let Ok(inbox) = PortalMailbox::inbox(
        &s,
        Some(row.inbox.t_o),
        row.expires_unix.max(0) as u64,
        started,
    ) else {
        return nothing(Refreshed::Later);
    };
    let seq = match snapshot::next_seq(state, &row.id) {
        Ok(Some(seq)) => seq,
        Ok(None) => return nothing(Refreshed::Ended),
        Err(_) => return nothing(Refreshed::Later),
    };
    let parts = match gather.await {
        Ok(p) => p,
        Err(r) => return nothing(r),
    };
    let keys = crate::portal::keys::PairingKeys::from_secret(&s);
    let Ok(body) = snapshot::seal(&keys, &inbox.m, &row.id, row.pv, seq, started, &parts) else {
        return nothing(Refreshed::Later);
    };
    // A pairing that ends meanwhile has had its inbox deleted. `Err`: the store can't be read.
    let live =
        || crate::owner::portal_pairings::live(state, &row.id, clock() as i64).map(|r| r.is_some());
    let written = upload(setup, &inbox, seq, &body, clock(), &live).await;
    if matches!(live(), Ok(false)) {
        let _ = setup.client().close_portal(&inbox).await;
        return nothing(Refreshed::Later);
    }
    match written {
        Some(Written::Stored) => (Refreshed::Sent, onchain_seen(&parts)),
        // The page has the newer one; what this one read of the on-chain pause settles nothing.
        Some(Written::Taken) => nothing(Refreshed::Older),
        Some(Written::Gone) | None => nothing(Refreshed::Later),
    }
}

/// Upload a sealed report. The inbox is opened, which needs a pass, only when the relay doesn't
/// hold it: a new pairing, or a relay restart; never for a pairing that isn't `live` any more.
/// `None`: not uploaded.
async fn upload<T: Transport>(
    setup: &Setup<T>,
    inbox: &PortalMailbox,
    seq: u32,
    body: &[u8],
    now: u64,
    live: &(dyn Fn() -> std::io::Result<bool> + Sync),
) -> Option<Written> {
    match setup.client().write_o2p(inbox, seq, body, now).await.ok()? {
        Written::Gone => {}
        w => return Some(w),
    }
    let pass = setup.pass(now).await.ok()?;
    if !matches!(live(), Ok(true)) {
        return None;
    }
    setup.client().open_portal(inbox, &pass, now).await.ok()?;
    setup.client().write_o2p(inbox, seq, body, now).await.ok()
}

#[cfg(test)]
mod link_state_tests {
    use super::*;

    #[test]
    fn a_wallet_not_confirmed_yet_says_when_to_try_again() {
        let said = |age| {
            let e = not_confirmed(Unconfirmed::TooNew { settled_age_s: age });
            let d = e.data.unwrap();
            assert_eq!(d["code"], "wallet_not_confirmed");
            assert_eq!(d["link_created"], false);
            (e.message.to_string(), d["try_again_minutes"].as_u64())
        };
        let (m, n) = said(Some(1));
        assert!(m.ends_with("in about 1 minute.") && n == Some(1), "{m}");
        let (m, n) = said(Some(1_074));
        assert!(m.ends_with("in about 23 minutes.") && n == Some(23), "{m}");
        let (m, n) = said(None);
        assert!(m.ends_with("half an hour.") && n == Some(30), "{m}");
        let e = not_confirmed(Unconfirmed::Unread);
        assert!(e.data.unwrap()["try_again_minutes"].is_null());
    }

    const MINE: [u8; 16] = [1; 16];
    const OTHER: [u8; 16] = [2; 16];

    fn state(
        here: Option<([u8; 16], LinkState)>,
        on_disk: Option<([u8; 16], u64)>,
    ) -> serde_json::Value {
        link_report(here, on_disk, 100).unwrap()
    }

    #[test]
    fn a_link_of_this_process_says_how_it_stands() {
        let mine = |s| Some((MINE, s));
        assert_eq!(
            state(mine(LinkState::Open), Some((MINE, 200))),
            json!({ "state": "open" })
        );
        // The mailbox stays on disk for a while after a pairing.
        assert_eq!(
            state(mine(LinkState::Paired), Some((MINE, 200))),
            json!({ "state": "paired" })
        );
        assert_eq!(
            state(mine(LinkState::Ended("not_owner")), None),
            json!({ "state": "ended", "reason": "not_owner" })
        );
        assert_eq!(link_report(None, None, 100), None);
    }

    #[test]
    fn a_new_link_ends_only_one_still_open() {
        assert_eq!(
            replaced((MINE, LinkState::Open), MINE),
            (MINE, LinkState::Ended("replaced"))
        );
        for state in [LinkState::Paired, LinkState::Ended("not_owner")] {
            assert_eq!(replaced((MINE, state), MINE), (MINE, state));
        }
    }

    #[test]
    fn a_link_of_another_process_is_said_as_that() {
        for here in [None, Some((MINE, LinkState::Open))] {
            let v = state(here, Some((OTHER, 200)));
            assert_eq!(v["state"], "other_process");
            assert_eq!(v["expired"], false);
        }
        let v = state(None, Some((OTHER, 100)));
        assert_eq!(v["expired"], true);
        // Nothing of the mailbox itself.
        assert!(!v.to_string().contains(&hex::encode(OTHER)));
    }
}
