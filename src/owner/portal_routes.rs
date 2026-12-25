//! The owner page's own reads for Home, Needs you and
//! Activity, and clearing a failed attempt.
//!
//! Owner routes (owner token, write build), not agent tools: they re-say what
//! the agent's tools already serve, in the owner's words, so the agent's tool
//! surface does not change. The data comes through the same console dispatch
//! the page already uses, so both surfaces read one source.

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde_json::{Value, json};

use rmcp::handler::server::wrapper::Parameters;

use super::console::{ConsoleAction, ConsoleOutcome, console_dispatch};
use super::overview::{PlanRead, WalletRead, WalletReads, overview};
use super::{
    AppState, activity_feed, agent_state, authed, needs_sources, needs_you, protection_status,
    readiness,
};

pub const NEEDS_YOU_ROUTE: &str = "/api/owner/needs-you";
pub const HOME_ROUTE: &str = "/api/owner/home";
pub const ACTIVITY_ROUTE: &str = "/api/owner/activity";
pub const DISMISS_ROUTE: &str = "/api/owner/activity/dismiss";
/// The Rules and Billing pages' reads, in the owner's words.
pub const RULES_ROUTE: &str = "/api/owner/rules";
pub const RECIPIENTS_ROUTE: &str = "/api/owner/recipients";
pub const BILLING_ROUTE: &str = "/api/owner/billing";
/// The Rules page's plan layout (the next plan's layers, the new
/// layout's move, and that a smaller plan isn't available yet).
pub const PLAN_LAYOUT_ROUTE: &str = "/api/owner/plan-layout";
/// Every change waiting for the owner (the badge and the tray),
/// the same answer as the `get_pending_changes` tool and console action.
pub const PENDING_CHANGES_ROUTE: &str = "/api/owner/pending-changes";

/// Home shows this many activity lines.
const HOME_ACTIVITY: usize = 5;
const DAY: i64 = 86_400;

fn unauthorized() -> axum::response::Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

fn unavailable() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "This isn’t available right now. Nothing changed; try again."})),
    )
        .into_response()
}

fn chains(ctx: &crate::pipeline::PipelineCtx) -> std::collections::BTreeMap<String, String> {
    ctx.settings
        .machines
        .iter()
        .map(|(name, cfg)| (name.clone(), crate::kit_chain::canonicalize(&cfg.chain)))
        .collect()
}

/// Whether the owner's signed automatic renewal is on for this
/// Safe (the active mandate's consent, which Billing's toggle shows).
fn renewal_consent_in(ctx: &crate::pipeline::PipelineCtx, machine: &str) -> bool {
    readiness::renewal_on(&ctx.mandates, machine)
}

/// Everything that needs the owner: the store's list plus renewal notices,
/// stuck history and wallets to confirm (`needs_sources`).
pub(super) async fn needs(
    ctx: &crate::pipeline::PipelineCtx,
    now: i64,
) -> crate::error::Result<needs_sources::Listed> {
    let mut items = needs_you::collect(
        &ctx.indexer,
        &ctx.settings.state_dir(),
        &chains(ctx),
        &needs_you::CtxLookup(ctx),
        now,
    )?;
    items.extend(needs_sources::renewal_from_state_with(
        &ctx.settings.state_dir(),
        |m| renewal_consent_in(ctx, m),
    ));
    items.extend(needs_sources::layout_from_ctx(ctx, now));
    items.extend(needs_sources::stuck_from_store(ctx));
    items.extend(needs_sources::arrivals_refused_from_store(ctx));
    items.extend(super::needs_not_carried_out::from_store(ctx));
    #[cfg(feature = "write")]
    items.extend(needs_sources::perp_stops_from_state(ctx));
    items.extend(needs_sources::hl_key_stopped_from_ctx(ctx));
    #[cfg(feature = "write")]
    items.extend(needs_sources::hl_key_gone_from_ctx(ctx));
    items.extend(needs_sources::connections_from_settings(ctx, now));
    // Unfinished checkouts (local files only).
    items.extend(super::pending_changes::needs_items(ctx, now));
    let mut list = needs_sources::Listed::from(items);
    list.extend(needs_sources::wallets_live(ctx, now).await);
    list.extend(needs_sources::earlier_addresses_live(ctx, now).await);
    needs_you::order(&mut list.items);
    Ok(list)
}

async fn read(
    service: &crate::tools::Service,
    action: ConsoleAction,
    input: Value,
) -> Option<Value> {
    match console_dispatch(service, action, input).await {
        ConsoleOutcome::Ok(v) => Some(v),
        _ => None,
    }
}

fn rows(v: &Option<Value>, key: &str) -> Vec<Value> {
    v.as_ref()
        .and_then(|v| v.get(key))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// What Orbit knows about one payment transaction's receipt.
#[derive(Clone)]
enum Receipt {
    /// Read: its ERC-20 transfers (empty when it reverted).
    Read(Vec<activity_feed::TokenTransfer>),
    /// The last read failed at this time; not retried until it is old.
    Failed(std::time::Instant),
}

/// Receipts by lower-case transaction hash. A read receipt is final; a
/// failure is kept [`RECEIPT_RETRY_AFTER`] so a slow or down connection is
/// not asked again on every page load.
static PAYMENT_RECEIPTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Receipt>>,
> = std::sync::LazyLock::new(Default::default);
const RECEIPT_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
/// One read's bound, the same 5 s as Orbit's other short owner-page reads.
const RECEIPT_READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);
/// At most this many receipt reads at once: the cap Orbit already uses for
/// its per-token HyperEVM reads (`reads::hypercore_evm`).
const RECEIPT_READS_AT_ONCE: usize = 4;
/// Bounded memory. When full, failures are let go first, then an arbitrary
/// read (the map keeps no order): a receipt that was evicted is simply read
/// again, so a full cache never means a new receipt goes unkept.
const RECEIPT_CACHE_MAX: usize = 4096;

/// The reads running now, by lower-case hash, across every page load.
/// Pages that load close together share this set: a hash someone is already
/// reading is not read a second time, and the global permits below keep the
/// total at [`RECEIPT_READS_AT_ONCE`] whoever started them.
static RECEIPTS_IN_FLIGHT: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(Default::default);
static RECEIPT_READ_PERMITS: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(RECEIPT_READS_AT_ONCE);
static RECEIPT_READ_DONE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// A claimed hash with the guard that releases it. The guard exists from
/// the moment the hash is claimed, so a hash whose read never started is
/// released too when the claim is dropped.
type Claimed = (String, String, ReceiptClaim);

/// Take the hashes nobody is reading yet; the rest are already in flight.
fn claim_receipts(wanted: Vec<(String, String)>) -> (Vec<Claimed>, Vec<String>) {
    let Ok(mut flying) = RECEIPTS_IN_FLIGHT.lock() else {
        let all = wanted
            .into_iter()
            .map(|(c, h)| {
                let claim = ReceiptClaim(h.clone());
                (c, h, claim)
            })
            .collect();
        return (all, Vec::new());
    };
    let (mut mine, mut theirs) = (Vec::new(), Vec::new());
    for (chain, hash) in wanted {
        let key = hash.to_ascii_lowercase();
        if flying.insert(key.clone()) {
            let claim = ReceiptClaim(hash.clone());
            mine.push((chain, hash, claim));
        } else {
            theirs.push(key);
        }
    }
    (mine, theirs)
}

fn release_receipt(hash: &str) {
    if let Ok(mut flying) = RECEIPTS_IN_FLIGHT.lock() {
        flying.remove(&hash.to_ascii_lowercase());
    }
    RECEIPT_READ_DONE.notify_waiters();
}

/// Releases a claimed hash when dropped, so a read that is cancelled (a
/// dropped Activity request) never leaves it in flight for good.
struct ReceiptClaim(String);

impl Drop for ReceiptClaim {
    fn drop(&mut self) {
        release_receipt(&self.0);
    }
}

/// Wait (bounded by the read budget) until none of `hashes` is in flight.
async fn wait_for_receipts(hashes: &[String]) {
    let _ = tokio::time::timeout(RECEIPT_READ_BUDGET, async {
        while hashes.iter().any(|h| receipt_in_flight(h)) {
            let done = RECEIPT_READ_DONE.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if !hashes.iter().any(|h| receipt_in_flight(h)) {
                break;
            }
            done.await;
        }
    })
    .await;
}

fn receipt_in_flight(hash: &str) -> bool {
    RECEIPTS_IN_FLIGHT
        .lock()
        .is_ok_and(|f| f.contains(&hash.to_ascii_lowercase()))
}

/// The cache's answer: `Some(Some(t))` read, `Some(None)` failed recently
/// (or reverted: no transfers), `None` not known yet.
fn cached_transfers(hash: &str) -> Option<Option<Vec<activity_feed::TokenTransfer>>> {
    let cache = PAYMENT_RECEIPTS.lock().ok()?;
    match cache.get(&hash.to_ascii_lowercase())? {
        Receipt::Read(t) => Some(Some(t.clone())),
        Receipt::Failed(at) if at.elapsed() < RECEIPT_RETRY_AFTER => Some(None),
        Receipt::Failed(_) => None,
    }
}

fn remember(hash: &str, receipt: Receipt) {
    let Ok(mut cache) = PAYMENT_RECEIPTS.lock() else {
        return;
    };
    insert_bounded(&mut cache, RECEIPT_CACHE_MAX, hash, receipt);
}

/// Keep `receipt`, making room first when the cache is full.
fn insert_bounded(
    cache: &mut std::collections::HashMap<String, Receipt>,
    max: usize,
    hash: &str,
    receipt: Receipt,
) {
    let key = hash.to_ascii_lowercase();
    if cache.len() >= max && !cache.contains_key(&key) {
        cache.retain(|_, r| matches!(r, Receipt::Read(_)));
        if cache.len() >= max
            && let Some(old) = cache.keys().next().cloned()
        {
            cache.remove(&old);
        }
    }
    cache.insert(key, receipt);
}

/// Read one payment transaction's receipt (bounded) into the
/// cache. A reverted transaction is read, with no transfers.
async fn read_receipt(ctx: &crate::pipeline::PipelineCtx, chain: &str, hash: &str) {
    use alloy::providers::Provider;
    let read = async {
        let tx: alloy::primitives::B256 = hash.parse().ok()?;
        let provider = ctx.providers.get(chain).ok()?;
        let receipt =
            tokio::time::timeout(RECEIPT_READ_BUDGET, provider.get_transaction_receipt(tx))
                .await
                .ok()?
                .ok()??;
        if !receipt.status() {
            return Some(Vec::new());
        }
        Some(
            receipt
                .inner
                .logs()
                .iter()
                .filter_map(|l| {
                    let d = l
                        .log_decode::<crate::chain::module::IERC20::Transfer>()
                        .ok()?;
                    Some(activity_feed::TokenTransfer {
                        token: l.address(),
                        from: d.inner.data.from,
                        to: d.inner.data.to,
                        value: d.inner.data.value,
                    })
                })
                .collect(),
        )
    };
    match read.await {
        Some(t) => remember(hash, Receipt::Read(t)),
        None => remember(hash, Receipt::Failed(std::time::Instant::now())),
    }
}

/// Read every receipt in `wanted` that nobody else is reading, at most
/// [`RECEIPT_READS_AT_ONCE`] at once across all callers. With `wait`,
/// also wait (bounded) for the ones another load already started.
async fn read_receipts(
    ctx: &crate::pipeline::PipelineCtx,
    wanted: Vec<(String, String)>,
    wait: bool,
) {
    use futures::StreamExt;
    let (mine, theirs) = claim_receipts(wanted);
    futures::stream::iter(mine)
        .map(|(chain, hash, claim)| async move {
            // Permits are global. The claim releases the hash when this
            // future ends or is dropped.
            let _claim = claim;
            if let Ok(_permit) = RECEIPT_READ_PERMITS.acquire().await {
                read_receipt(ctx, &chain, &hash).await;
            }
        })
        .buffer_unordered(RECEIPT_READS_AT_ONCE)
        .collect::<Vec<()>>()
        .await;
    if wait && !theirs.is_empty() {
        wait_for_receipts(&theirs).await;
    }
}

/// Each payment event gets its amount fields
/// (`activity_feed::payment_amount`): from the payment transaction's own
/// receipt, which must pay the confirmed quote's billing recipient; the
/// quote is otherwise only a cross-check. With `wait` (the Activity page)
/// unknown receipts are read first, capped and bounded; without it (Home)
/// the rows answer at once from what is known, and the reads run in the
/// background so a later load has the amounts.
async fn with_payment_amounts(service: &crate::tools::Service, events: &mut [Value], wait: bool) {
    let settings = service.settings();
    let state = settings.state_dir();
    let ctx = service.pipeline();
    struct Payment {
        index: usize,
        safe: alloy::primitives::Address,
        chain: Option<String>,
        hash: Option<String>,
        payload: Value,
        paid_at: Option<i64>,
        review: Option<crate::onboard::subscription_consent::Review>,
    }
    let payments: Vec<Payment> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.get("kind").and_then(Value::as_str) == Some("SubscriptionCollectionObserved")
        })
        .map(|(index, e)| {
            let payload = e.get("payload").cloned().unwrap_or(Value::Null);
            let hash = e
                .get("tx_hash")
                .and_then(Value::as_str)
                .or_else(|| payload.get("tx_hash").and_then(Value::as_str))
                .map(str::to_string);
            let machine = e.get("safe").and_then(Value::as_str);
            let cfg = machine.and_then(|m| Some((m, settings.machines.get(m)?)));
            let chain_id = cfg.and_then(|(_, c)| crate::chain::chain_id_for(&c.chain));
            let review = cfg.zip(chain_id).and_then(|((m, c), chain_id)| {
                crate::onboard::subscription_consent::load(
                    &state,
                    &crate::onboard::subscription_consent::Payer {
                        safe: m.to_string(),
                        chain: c.chain.clone(),
                        chain_id,
                        safe_address: c.safe,
                        module_address: c.module,
                    },
                )
                .ok()
                .flatten()
            });
            Payment {
                index,
                safe: cfg.map(|(_, c)| c.safe).unwrap_or_default(),
                // Subscriptions are paid on Base only.
                chain: cfg
                    .filter(|_| chain_id == Some(crate::onboard::subscribe::HUB_CHAIN_ID))
                    .map(|(_, c)| c.chain.clone()),
                hash,
                payload,
                paid_at: e.get("ts").and_then(Value::as_i64),
                review,
            }
        })
        .collect();
    let wanted: Vec<(String, String)> = payments
        .iter()
        .filter_map(|p| Some((p.chain.clone()?, p.hash.clone()?)))
        .filter(|(_, h)| cached_transfers(h).is_none())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if !wanted.is_empty() {
        if wait {
            read_receipts(&ctx, wanted, true).await;
        } else {
            let ctx = ctx.clone();
            tokio::spawn(async move { read_receipts(&ctx, wanted, false).await });
        }
    }
    for p in payments {
        let known = p
            .chain
            .as_ref()
            .and(p.hash.as_deref())
            .and_then(cached_transfers)
            .flatten();
        // `known`: Some(transfers) only for a receipt that was read (a
        // reverted one reads as no transfers); a failed or missing read is
        // None, the only case the quote may stand in for.
        let receipt = activity_feed::ReceiptEvidence::from_read(
            known.as_deref(),
            p.safe,
            activity_feed::quote_receiver(p.review.as_ref(), &p.payload),
        );
        let fields = activity_feed::payment_amount(
            receipt,
            p.review.as_ref(),
            &p.payload,
            p.paid_at.unwrap_or(i64::MIN),
        );
        if let Some(fields) = fields.as_object() {
            for (k, v) in fields {
                events[p.index][k] = v.clone();
            }
        }
    }
}

/// The timeline between `from` and `to` (unix seconds), newest first.
/// `complete` is false when a source could not be read or hit its bound.
/// `wait_for_amounts`: the Activity page waits (bounded) for payment
/// receipts; Home never does.
pub(super) async fn timeline(
    service: &crate::tools::Service,
    reviews: &[needs_you::NeedItem],
    from: i64,
    to: i64,
    wait_for_amounts: bool,
) -> (Vec<activity_feed::Entry>, bool) {
    let since = from.to_string();
    let (x, o, e) = futures::join!(
        read(
            service,
            ConsoleAction::ListExecutions,
            json!({"since": since, "limit": 500})
        ),
        read(
            service,
            ConsoleAction::ListOperations,
            json!({"since": since, "limit": 500})
        ),
        read(
            service,
            ConsoleAction::GetHistory,
            json!({"safe": "*", "view": "events", "from": since, "to": to.to_string()})
        ),
    );
    let bounded = |v: &Option<Value>| {
        v.as_ref().is_some_and(|v| {
            v.get("truncated").and_then(Value::as_bool) == Some(true)
                || v.get("next_cursor").is_some_and(|c| !c.is_null())
        })
    };
    let complete = x.is_some() && o.is_some() && e.is_some() && !bounded(&x) && !bounded(&o);
    let mut events = rows(&e, "events");
    with_payment_amounts(service, &mut events, wait_for_amounts).await;
    let mut entries = activity_feed::timeline(
        &rows(&x, "executions"),
        &rows(&o, "operations"),
        &events,
        reviews,
    );
    // Orbit's Hyperliquid key used again after the wallet re-added it (issue 199, local).
    entries.extend(activity_feed::readd_lifts(&crate::hl_agent::readd_lifts(
        &service.settings().state_dir(),
    )));
    // Checkouts sent to the Safe app and not finished (local).
    let ctx = service.pipeline();
    let (checkouts, _) =
        super::pending_changes::checkouts(&ctx, |f| service.checkout_local_proposal_status(f));
    let seen: std::collections::BTreeSet<String> = entries.iter().map(|e| e.id.clone()).collect();
    entries.extend(
        checkouts
            .iter()
            .filter_map(super::pending_changes::waiting_entry)
            .filter(|e| !seen.contains(&e.id)),
    );
    entries.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.id.cmp(&b.id)));
    entries.retain(|en| en.time >= from && en.time <= to || en.category == "waiting");
    (entries, complete)
}

/// Whether every curator that was asked reported the plan. Without a key, or without a curator,
/// nothing was asked, and that is no failed read.
fn plan_reported(status: &Value) -> bool {
    status["curators"].as_array().is_some_and(|all| {
        all.iter().all(|c| {
            matches!(
                c["read"].as_str(),
                Some("reported" | "no_key" | "key_not_for_this_endpoint")
            )
        })
    })
}

/// How long a reported plan is used again: its state changes by the day. One that is due is read
/// each time, so the item goes as soon as it is paid.
const PLAN_REUSE: std::time::Duration = std::time::Duration::from_secs(300);
type LastPlan = Option<(std::time::Instant, PlanRead)>;
static LAST_PLAN: std::sync::Mutex<LastPlan> = std::sync::Mutex::new(None);

pub(super) fn plan_kept(status: Option<&Value>) -> bool {
    status.is_some_and(|s| super::rules_read::current_plan(s)["state"] != "due")
}

/// One wallet's billing answer; `None` when it failed, or a curator that was asked didn't report.
/// Passive: it runs on its own while a page is paired, and must not touch a payment.
pub(super) async fn plan_answer(service: &crate::tools::Service, safe: &str) -> Option<Value> {
    let input = json!({"safe": safe, "refresh_index": false});
    tokio::time::timeout(
        needs_sources::OWNER_READ_TIMEOUT,
        read(service, ConsoleAction::BillingStatus, input),
    )
    .await
    .ok()
    .flatten()
    .filter(plan_reported)
}

/// The paying wallet's plan (the one on Base, else the first), within the owner-read bound.
/// `None` when no wallet is set up.
pub(super) async fn plan_read(service: &crate::tools::Service) -> Option<PlanRead> {
    let settings = service.settings();
    let wallets = || settings.machines.iter().filter(|(_, c)| !c.safe.is_zero());
    let (name, cfg) = wallets()
        .find(|(_, c)| crate::chain::chain_id_for(&c.chain) == Some(8453))
        .or_else(|| wallets().next())?;
    let mut plan = PlanRead {
        safe: name.clone(),
        address: cfg.safe.to_checksum(None),
        chain: cfg.chain.clone(),
        status: None,
    };
    if let Ok(last) = LAST_PLAN.lock()
        && let Some((at, p)) = last.as_ref()
        && at.elapsed() < PLAN_REUSE
        && (&p.safe, &p.address, &p.chain) == (&plan.safe, &plan.address, &plan.chain)
    {
        return Some(p.clone());
    }
    plan.status = plan_answer(service, name).await;
    if plan_kept(plan.status.as_ref())
        && let Ok(mut last) = LAST_PLAN.lock()
    {
        *last = Some((std::time::Instant::now(), plan.clone()));
    }
    Some(plan)
}

/// Each wallet's reads and the paying wallet's plan, together: what [`overview`] is made from.
pub(super) async fn overview_reads(
    service: &crate::tools::Service,
) -> (WalletReads, Option<PlanRead>) {
    futures::join!(wallet_reads(service), plan_read(service))
}

pub(super) async fn needs_you_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let ctx = state.ctx();
    // Each wallet's readiness beside the list (ORBIT-SHAPES 1.3), when the tools are up.
    let (items, wallets) = futures::join!(needs(&ctx, chrono::Utc::now().timestamp()), async {
        match state.service.as_ref() {
            Some(service) => Some(overview_reads(service).await),
            None => None,
        }
    });
    match items {
        Ok(items) => {
            let Some((reads, plan)) = wallets else {
                return Json(json!({ "items": items.items, "readiness": null })).into_response();
            };
            let now = chrono::Utc::now().timestamp();
            let all = overview(Some(items), &reads, plan.as_ref(), now);
            Json(
                json!({ "items": all.needs, "readiness": reads.readiness, "overview": all.part(crate::terms::overview_state(&ctx.settings)) }),
            )
            .into_response()
        }
        Err(e) => {
            tracing::warn!(error = %e, "needs-you list could not be read");
            unavailable()
        }
    }
}

#[derive(Debug, serde::Deserialize)]
pub struct ActivityQuery {
    /// How many days back from `before` (1 to 31; default 7).
    pub days: Option<i64>,
    /// The end of the window, unix seconds (default now).
    pub before: Option<i64>,
}

pub(super) async fn activity_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ActivityQuery>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    let now = chrono::Utc::now().timestamp();
    let to = q.before.unwrap_or(now).min(now);
    let from = to - q.days.unwrap_or(7).clamp(1, 31) * DAY;
    let ctx = state.ctx();
    // Reviews only belong on the newest page.
    let reviews = if q.before.is_none() {
        needs(&ctx, now).await.unwrap_or_default().items
    } else {
        Vec::new()
    };
    let (entries, complete) = timeline(service, &reviews, from, to, true).await;
    Json(json!({ "entries": entries, "from": from, "to": to, "complete": complete }))
        .into_response()
}

/// One protection status per Safe, the same answer for Home, Settings and Needs you.
/// Each Safe's verdict is `get_onboarding_status`'s `protection`, read within the owner-read bound;
/// a Safe whose setup hasn't finished has no protection entry (its readiness says so).
/// Each read runs the full status per Safe (paid network calls), so Home and the protection route
/// share an answer this young while every entry in it was read fresh; anything not read fresh is
/// read again, so "check again" always checks.
const PROTECTION_REUSE: std::time::Duration = std::time::Duration::from_secs(60);
static LAST_PROTECTION: std::sync::Mutex<Option<(std::time::Instant, WalletReads)>> =
    std::sync::Mutex::new(None);

pub(super) async fn protection_networks(service: &crate::tools::Service) -> Vec<Value> {
    wallet_reads(service).await.protection
}

/// Each Safe's setup status, read once within the owner-read bound, as the protection status per
/// Safe and the readiness per Safe (`{safe, address, chain, readiness}`). A read where every
/// protection entry was fresh is shared for `PROTECTION_REUSE`; any other read is redone.
pub(super) async fn wallet_reads(service: &crate::tools::Service) -> WalletReads {
    if let Ok(last) = LAST_PROTECTION.lock()
        && let Some((at, reads)) = last.as_ref()
        && at.elapsed() < PROTECTION_REUSE
        && reads
            .protection
            .iter()
            .all(|n| n["read"]["status"] == "fresh")
    {
        return reads.clone();
    }
    let reads = read_wallets(service).await;
    if let Ok(mut last) = LAST_PROTECTION.lock() {
        *last = Some((std::time::Instant::now(), reads.clone()));
    }
    reads
}

/// The uncached read behind `wallet_reads`. A status that couldn't be read gives protection
/// `unknown` and readiness `ready: null`, each with its last good answer when there is one.
pub(super) async fn read_wallets(service: &crate::tools::Service) -> WalletReads {
    let settings = service.settings();
    let state_dir = settings.state_dir();
    let restart_pending = crate::watchdog_restart::pending_restart(&state_dir).is_some();
    let saved = protection_status::load_saved(&state_dir);
    let saved_readiness = readiness::load_saved(&state_dir);
    // A connected Safe that was never set up has no protection and no setup to finish.
    let never_set_up: std::collections::BTreeSet<_> = settings
        .machines
        .iter()
        .filter(|(_, c)| {
            !c.safe.is_zero() && !crate::onboard::setup_scope::counts_as_set_up(&settings, c)
        })
        .map(|(name, _)| name.clone())
        .collect();
    let reads = settings.machines.iter().map(|(machine, cfg)| {
        let svc = service.clone();
        let machine = machine.clone();
        let unread = json!({
            "status": "unknown",
            "reason": crate::tools::PROTECTION_NOT_CHECKED,
            "chain": cfg.chain,
            "safe_address": cfg.safe,
        });
        let (chain, address) = (cfg.chain.clone(), cfg.safe);
        async move {
            let args = crate::tools::OnboardingStatusArgs {
                machine: Some(machine.clone()),
                chain: None,
                detail: None,
            };
            let read = tokio::time::timeout(
                needs_sources::OWNER_READ_TIMEOUT,
                svc.get_onboarding_status(Parameters(args)),
            )
            .await;
            let status = match read.map(super::console::unwrap_result) {
                Ok(ConsoleOutcome::Ok(v)) => Some(v),
                _ => None,
            };
            let verdict = status
                .as_ref()
                .map(|v| v["protection"].clone())
                .unwrap_or(unread);
            let ready = status.as_ref().and_then(|v| v.get("readiness").cloned());
            (machine, chain, address, verdict, ready, status)
        }
    });
    let now = chrono::Utc::now().timestamp();
    let mut out = Vec::new();
    let mut ready_out = Vec::new();
    let mut fresh_readiness = Vec::new();
    let mut wallets = Vec::new();
    for (machine, chain, address, verdict, ready, status) in futures::future::join_all(reads).await
    {
        let unused = never_set_up.contains(&machine);
        if !address.is_zero() && !unused {
            wallets.push(WalletRead {
                safe: machine.clone(),
                address: address.to_checksum(None),
                chain: chain.clone(),
                status,
                not_confirmed: crate::onboard::connected_safe::not_confirmed(&settings, &machine),
            });
        }
        let ready = match ready {
            Some(r) => {
                fresh_readiness.push((machine.clone(), r.clone()));
                r
            }
            None => readiness::not_read(saved_readiness.get(&machine)),
        };
        ready_out.push(json!({
            "safe": machine, "address": address, "chain": chain, "readiness": ready,
            "never_set_up": unused,
        }));
        if verdict.is_null() || unused {
            continue;
        }
        let fresh = protection_status::entry(&machine, &verdict, restart_pending, now);
        out.push(protection_status::with_last_good(
            fresh,
            saved.get(&machine),
            now,
        ));
    }
    // Saving is a convenience for the next failed read; a failed save changes nothing now.
    let _ = protection_status::save(&state_dir, &out);
    let _ = readiness::save(&state_dir, &fresh_readiness);
    WalletReads {
        protection: out,
        readiness: ready_out,
        none_set_up: wallets.is_empty(),
        wallets,
    }
}

pub(super) async fn protection_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    Json(json!({ "networks": protection_networks(service).await })).into_response()
}

pub(super) async fn home_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    let now = chrono::Utc::now().timestamp();
    Json(home_doc(service, &state.ctx(), now, overview_reads(service)).await).into_response()
}

/// The overview's answer, from these wallet and plan reads.
pub(super) async fn home_doc(
    service: &crate::tools::Service,
    ctx: &crate::pipeline::PipelineCtx,
    now: i64,
    reads: impl std::future::Future<Output = (WalletReads, Option<PlanRead>)>,
) -> Value {
    // What needs the owner (and the timeline after it)
    // runs beside the portfolio, which is the saved readings only: Home opens
    // fast and the Portfolio page is where a fresh read happens.
    let ((items, (mut activity, _)), portfolio, (reads, plan)) = futures::join!(
        async {
            let items = needs(ctx, now).await;
            let reviews = items.as_ref().map_or(&[][..], |l| &l.items);
            let activity = timeline(service, reviews, now - 7 * DAY, now, false).await;
            (items, activity)
        },
        super::console::home_portfolio(service),
        reads,
    );
    let all = overview(items.ok(), &reads, plan.as_ref(), now);
    activity.truncate(HOME_ACTIVITY);
    // The quiet Terms banner for an install that
    // hasn't accepted the current Terms; null once they are.
    let terms =
        crate::terms::not_accepted(&ctx.settings).then(|| crate::terms::status_json(&ctx.settings));
    json!({
        "terms": terms,
        "agent": { "state": agent_state::read_state(&ctx.indexer, ctx.settings.mcp.execution_paused), "actions_today": agent_state::actions_today(ctx, now),
            "limits": agent_state::limits(ctx) },
        "needs_you": all.needs,
        "overview": all.part(crate::terms::overview_state(&ctx.settings)),
        "portfolio": portfolio,
        "protection": { "networks": reads.protection },
        "readiness": reads.readiness,
        "activity": activity,
    })
}

/// `{"id"}` for one failed attempt, or `{"ids": [...]}` for the attempts the page shows as one line,
/// so one owner signature clears the group (DIA-3418).
pub(super) async fn dismiss_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    // Owner token AND same origin, like every owner write.
    if !super::owner_origin_matches(&headers) {
        return super::wrong_origin();
    }
    let Some(ids) = body
        .ok()
        .and_then(|Json(v)| crate::tools::owner_page_steps::dismiss_ids(&v))
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Nothing changed. The request was not understood."})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    let now = chrono::Utc::now().timestamp();
    let mut all = true;
    for id in &ids {
        let result = ctx
            .indexer
            .lock()
            .map_err(|_| ())
            .and_then(|s| crate::reliability::settle_one(&s, id, now).map_err(|_| ()));
        match result {
            Ok(true) => ctx.audit.record(
                "owner_endpoint",
                "all",
                "n/a",
                crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
                &json!({"operation_cleared": id, "by": "owner"}).to_string(),
                None,
                None,
                None,
                None,
            ),
            Ok(false) => all = false,
            Err(()) => return unavailable(),
        }
    }
    if all {
        Json(json!({"cleared": true})).into_response()
    } else {
        (
            StatusCode::CONFLICT,
            Json(json!({"cleared": false, "error": "This can’t be cleared: it may still be running, or it’s already done."})),
        )
            .into_response()
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeQuery {
    /// The configured Safe's name.
    pub safe: String,
}

fn not_found() -> axum::response::Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "This Safe isn’t set up yet."})),
    )
        .into_response()
}

/// What the Rules page shows for one Safe.
pub(super) async fn rules_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    q: Result<Query<SafeQuery>, axum::extract::rejection::QueryRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Ok(Query(q)) = q else {
        return not_found();
    };
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    match service.owner_rules(&q.safe) {
        Ok(v) => Json(v).into_response(),
        Err(_) => not_found(),
    }
}

/// Who one Safe can send to and how much each send may move; the rules
/// are on `Service::owner_recipients`.
pub(super) async fn recipients_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    q: Result<Query<SafeQuery>, axum::extract::rejection::QueryRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Ok(Query(q)) = q else {
        return not_found();
    };
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    match service.owner_recipients(&q.safe).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => not_found(),
    }
}

/// The plan layout for one Safe. The token is checked before anything
/// is read, the query included.
pub(super) async fn plan_layout_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    q: Result<Query<SafeQuery>, axum::extract::rejection::QueryRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Ok(Query(q)) = q else {
        return not_found();
    };
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    match service.owner_plan_layout(&q.safe).await {
        Ok(v) => Json(v).into_response(),
        Err(e) if e.contains("isn't set up") => not_found(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": e}))).into_response(),
    }
}

/// What the Billing page shows for one Safe: the plan, its dates,
/// automatic renewal and renewal notices, from the same billing read the
/// agent's tool serves.
pub(super) async fn billing_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    q: Result<Query<SafeQuery>, axum::extract::rejection::QueryRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Ok(Query(q)) = q else {
        return not_found();
    };
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    let ctx = state.ctx();
    if !ctx.settings.machines.contains_key(&q.safe) {
        return not_found();
    }
    let status = read(
        service,
        ConsoleAction::BillingStatus,
        json!({"safe": q.safe}),
    )
    .await
    .unwrap_or(Value::Null);
    let notices: Vec<Value> =
        needs_sources::renewal_from_state_with(&ctx.settings.state_dir(), |m| {
            renewal_consent_in(&ctx, m)
        })
        .into_iter()
        .filter(|n| n.open_safe.as_deref().is_none_or(|s| s == q.safe))
        .map(|n| json!({"title": n.title, "detail": n.detail, "cause": n.technical["cause"]}))
        .collect();
    let mut out = super::rules_read::billing(&status, &notices);
    // The country on file for the paid plan ("Country of residence"),
    // from the plan's checkout statement on this computer; none, none shown.
    let tier = super::rules_read::current_plan(&status)["tier"]
        .as_str()
        .map(str::to_string);
    if let (Some(tier), Ok((_, scope, _))) = (tier, service.billing_scope(Some(q.safe.clone())))
        && let Some(c) =
            crate::vat_checkout::declared_country(&ctx.settings.state_dir(), scope, &tier)
    {
        out["country"] = json!(c);
    }
    // Receipts and invoices come from the billing
    // service; with none configured, the payment rows don't offer them.
    out["receipts"] = json!(crate::vat_checkout::billing_configured(
        ctx.settings.packages.billing_url()
    ));
    Json(out).into_response()
}

/// `get_pending_changes`, as a GET for the shell's badge.
pub(super) async fn pending_changes_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let Some(service) = state.service.as_ref() else {
        return unavailable();
    };
    match service.pending_changes_read() {
        Ok(v) => Json(v).into_response(),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod payment_receipt_cache_tests {
    use super::*;

    /// A read receipt is kept; a failure is kept for
    /// a minute (no retry on every load), then asked again.
    #[test]
    fn failures_wait_a_minute_and_reads_are_kept() {
        let read = format!("0x{}", "a1".repeat(32));
        let failed = format!("0x{}", "b2".repeat(32));
        let stale = format!("0x{}", "c3".repeat(32));
        assert!(cached_transfers(&read).is_none());
        remember(&read, Receipt::Read(Vec::new()));
        assert_eq!(
            cached_transfers(&read.to_uppercase().replace("0X", "0x")),
            Some(Some(Vec::new()))
        );
        remember(&failed, Receipt::Failed(std::time::Instant::now()));
        assert_eq!(cached_transfers(&failed), Some(None));
        let old = std::time::Instant::now()
            .checked_sub(RECEIPT_RETRY_AFTER + std::time::Duration::from_secs(1))
            .unwrap();
        remember(&stale, Receipt::Failed(old));
        assert_eq!(cached_transfers(&stale), None);
    }

    /// A full cache evicts instead of refusing the new receipt, and
    /// pages that load together share one in-flight set.
    #[test]
    fn a_full_cache_keeps_the_new_receipt_and_loads_share_reads() {
        let mut c = std::collections::HashMap::new();
        for i in 0..4 {
            insert_bounded(&mut c, 4, &format!("0x{i:064x}"), Receipt::Read(Vec::new()));
        }
        insert_bounded(
            &mut c,
            4,
            "0xAA",
            Receipt::Failed(std::time::Instant::now()),
        );
        assert_eq!(c.len(), 4, "full: one made room");
        assert!(c.contains_key("0xaa"), "the new receipt is kept");
        insert_bounded(&mut c, 4, "0xbb", Receipt::Read(Vec::new()));
        assert!(c.contains_key("0xbb") && c.len() == 4);

        let h = format!("0x{}", "e5".repeat(32));
        let wanted = vec![("base".to_string(), h.clone())];
        let (first, none) = claim_receipts(wanted.clone());
        assert_eq!((first.len(), none.len()), (1, 0));
        drop(first);
        let (first, none) = claim_receipts(wanted.clone());
        assert_eq!((first.len(), none.len()), (1, 0));
        let (second, shared) = claim_receipts(wanted);
        assert!(
            second.is_empty(),
            "a second load must not start a second read"
        );
        assert_eq!(shared, vec![h.clone()]);
        assert!(receipt_in_flight(&h.to_uppercase().replace("0X", "0x")));
        release_receipt(&h);
        assert!(!receipt_in_flight(&h));
    }

    /// A read that is dropped partway (a cancelled request) leaves
    /// nothing in flight, and a waiter is woken by it.
    #[tokio::test]
    async fn a_dropped_read_releases_its_hash_and_wakes_waiters() {
        let h = format!("0x{}", "f6".repeat(32));
        let (mine, _) = claim_receipts(vec![("base".into(), h.clone())]);
        assert_eq!(mine.len(), 1);
        let mine: Vec<Claimed> = mine;
        let read = async move {
            let _claims = mine;
            std::future::pending::<()>().await;
        };
        let waiter = tokio::spawn({
            let h = h.clone();
            async move { wait_for_receipts(&[h]).await }
        });
        // The read never finishes: dropping it (as a cancelled request does).
        let _ = tokio::time::timeout(std::time::Duration::from_millis(20), read).await;
        assert!(!receipt_in_flight(&h), "a dropped read must release");
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("the waiter is woken, not left to its full budget")
            .unwrap();
    }

    /// Every claimed hash is released on drop, whether or not its read
    /// started: more hashes than the 4 reads at once, dropped before and
    /// during the reads.
    #[tokio::test]
    async fn every_claimed_hash_is_released_when_the_load_is_dropped() {
        use futures::StreamExt;
        let hashes: Vec<String> = (0..6).map(|i| format!("0x{:064x}", 0xa000 + i)).collect();
        let wanted = || -> Vec<(String, String)> {
            hashes
                .iter()
                .map(|h| ("base".to_string(), h.clone()))
                .collect()
        };
        // Dropped before any read started.
        let (mine, _) = claim_receipts(wanted());
        assert_eq!(mine.len(), 6);
        assert!(hashes.iter().all(|h| receipt_in_flight(h)));
        drop(mine);
        assert!(hashes.iter().all(|h| !receipt_in_flight(h)));
        // Dropped during the reads: four futures started, two never polled.
        let (mine, _) = claim_receipts(wanted());
        let load = futures::stream::iter(mine)
            .map(|(_, _, claim)| async move {
                let _claim = claim;
                std::future::pending::<()>().await;
            })
            .buffer_unordered(RECEIPT_READS_AT_ONCE)
            .collect::<Vec<()>>();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(20), load).await;
        assert!(
            hashes.iter().all(|h| !receipt_in_flight(h)),
            "none may stay in flight after the load is dropped"
        );
    }

    /// The global permit count is the cap, whoever started the reads.
    #[test]
    fn the_permits_cap_reads_at_four_for_every_caller() {
        assert_eq!(
            RECEIPT_READ_PERMITS.available_permits(),
            RECEIPT_READS_AT_ONCE
        );
        assert_eq!(RECEIPT_READS_AT_ONCE, 4);
    }
}
