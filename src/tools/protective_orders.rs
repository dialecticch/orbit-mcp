//! Stop-loss and take-profit on a Safe's Hyperliquid account, signed by Orbit's registered operator key.
//!
//! It places reduce-only trigger orders that close a position Orbit has just read, and cancels
//! such orders. It can never open or add to a position. Three independent layers hold that, each
//! with its own test:
//!  1. TYPE: `hl_exchange::ProtectiveOrder` has no reduce-only field (the packer writes `r: true`),
//!     and its side and size come only from a `PositionToGuard` built from the position read in
//!     this same call.
//!  2. SCOPE: `hl_agent::protective_in_scope` re-parses the packed bytes before signing.
//!  3. EXCHANGE: Hyperliquid refuses a reduce-only order that would increase or flip the position.
//!
//! Every gate runs on every call (the confirm call is its own fresh call, so it re-reads
//! everything). The confirm must carry the preview's id, a hash of exactly what the preview
//! showed; if anything differs it does nothing. The local gates (stop switch, pause, mandate) and
//! the mark run a second time immediately before the signed order is sent. Success is the order
//! read back from the exchange, never an HTTP 200. Confirms for one account and market run one
//! at a time.
//!
//! The worst price comes only from the curator-signed `market_slippage_bps`, otherwise a limit at
//! the user's trigger. There is no wallet prompt and no extra click. After any action Orbit
//! executes, Orbit's leftover protection on a market now flat is cancelled ([`sweep_protection`]).
//!
//! The open-orders read is a local bounded `frontendOpenOrders` query.
use super::Service;
use super::hl_pause::{self, Asks, Pause};
use crate::hl_exchange::{
    self as hl, CancelProtective, ExchangeOutcome, PositionToGuard, ProtectiveAction,
    ProtectiveGrouping, ProtectiveOrder, WireDecimal,
};
use crate::packages::{ProtectiveKind, ProtectiveOrders};
use crate::reads::hypercore::ExtraAgent;
use alloy::primitives::Address;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

// ── the flow, independent of transport ──────────────────────────────────────

/// What the owner asked for. Deliberately no side and no size.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub market: String,
    pub stop_loss: Option<String>,
    pub take_profit: Option<String>,
    /// The agent's own worst-price allowance for this stop-loss, in basis points of its trigger
    /// price. First in [`stop_slippage`].
    pub stop_market_slippage_bps: Option<u32>,
}

/// Where a stop-loss's market allowance came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SlippageSource {
    /// The agent's value for this one order.
    ThisOrder,
    /// The owner's setting for the Safe (`set_stop_loss_slippage`).
    Owner,
    /// The package's suggested `market_slippage_bps`, for a market it lists.
    Package,
    /// The package's `unlisted_market_slippage_bps`, for a market the Safe's root binds but the
    /// package doesn't list.
    PackageUnlisted,
}

impl SlippageSource {
    pub(crate) fn words(self) -> &'static str {
        match self {
            Self::ThisOrder => "set for this order",
            Self::Owner => "your setting",
            Self::Package => "the package's suggestion",
            Self::PackageUnlisted => "the package's default for markets it doesn't list",
        }
    }
}

/// The stop-loss allowance in use and its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct StopSlippage {
    pub bps: u32,
    pub source: SlippageSource,
}

/// The stop-loss allowance is the agent's value for this order, else the owner's setting, else
/// the package's suggestion for a market it lists, else the package's default for a market it
/// doesn't list. The caller passes only the package value that applies to the market. None of
/// them set: no allowance, and the stop-loss stays a limit at its trigger price. Orbit adds no
/// value of its own.
pub(crate) fn stop_slippage(
    this_order: Option<u32>,
    owner: Option<u32>,
    package: Option<u32>,
    package_unlisted: Option<u32>,
) -> Option<StopSlippage> {
    [
        (this_order, SlippageSource::ThisOrder),
        (owner, SlippageSource::Owner),
        (package, SlippageSource::Package),
        (package_unlisted, SlippageSource::PackageUnlisted),
    ]
    .into_iter()
    .find_map(|(bps, source)| bps.map(|bps| StopSlippage { bps, source }))
}

/// The same structural check the package's value meets
/// (`validate_protective_orders`): an allowance of the whole price or more is
/// not a price. Not a policy number.
pub(crate) fn readable_slippage(bps: u32) -> Result<u32, String> {
    if bps == 0 || bps >= 10_000 {
        return Err(format!(
            "A stop-loss allowance is in basis points of the trigger price, from 1 to 9999; {bps} can't be used. Nothing was changed."
        ));
    }
    Ok(bps)
}

/// Basis points as a plain percentage: 500 is "5%", 25 is "0.25%".
pub(crate) fn percent(bps: u32) -> String {
    let whole = bps / 100;
    let frac = format!("{:02}", bps % 100);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{whole}%")
    } else {
        format!("{whole}.{frac}%")
    }
}

/// The one plain line on how a stop-loss exits now.
pub(crate) fn stop_slippage_words(s: Option<StopSlippage>) -> String {
    match s {
        Some(s) => format!(
            "A stop-loss sells at market once triggered, at most {} past its trigger price ({}).",
            percent(s.bps),
            s.source.words()
        ),
        None => "A stop-loss is a limit at its trigger price, which may not fill in a fast move: no market allowance is set for this order, by you or by the package.".into(),
    }
}

/// The line for markets the root binds but the package doesn't list, said only when it differs
/// from [`stop_slippage_words`].
pub(crate) fn unlisted_slippage_words(s: Option<StopSlippage>) -> String {
    match s {
        Some(s) => format!(
            "On markets the package doesn't list, it sells at market at most {} past its trigger price ({}).",
            percent(s.bps),
            s.source.words()
        ),
        None => "On markets the package doesn't list, it is a limit at its trigger price, which may not fill in a fast move.".into(),
    }
}

/// One market as the exchange describes it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MarketFacts {
    pub coin: String,
    pub asset: u32,
    pub sz_decimals: u32,
    pub mark: WireDecimal,
}

/// One resting order on the account, as `frontendOpenOrders` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenRow {
    pub oid: u64,
    pub coin: String,
    pub is_buy: bool,
    /// From the exchange's own `orderType` label; `None` for anything that is
    /// not a stop or a take-profit.
    pub kind: Option<ProtectiveKind>,
    pub trigger_px: Option<WireDecimal>,
    /// Only a literal JSON `true` counts.
    pub reduce_only: bool,
    pub is_trigger: bool,
    pub size: String,
    pub order_type: String,
    /// When the exchange says the order was placed (ms); `None` when it did not say, which is
    /// treated as "not provably before the close".
    pub placed_ms: Option<u64>,
    /// The order's client id as the exchange reports it (`0x` and 32 hex digits), when it has one.
    pub cloid: Option<String>,
}

impl OpenRow {
    fn is_protective_on(&self, coin: &str) -> bool {
        self.coin == coin && self.reduce_only && self.is_trigger && self.kind.is_some()
    }
    /// Whether this reduce-only order can't reduce a position on this side: a sell guards a long,
    /// a buy guards a short.
    fn is_for_the_other_side(&self, long: bool) -> bool {
        self.is_buy == long
    }
}

/// The reads and the one write the flow needs. Production is [`HttpVenue`];
/// the tests script a fake exchange.
pub(crate) trait Venue {
    async fn agents(&self) -> Result<Vec<ExtraAgent>, &'static str>;
    /// The signed position size in `coin`, `None` when flat. Any answer that
    /// cannot be read exactly is an `Err`, never `None`.
    async fn position(&self, coin: &str) -> Result<Option<String>, &'static str>;
    async fn market(&self, coin: &str) -> Result<Option<MarketFacts>, &'static str>;
    /// The resting orders on one perp dex (`""` is the default dex; a HIP-3 market's orders
    /// rest only on its own dex).
    async fn open_orders(&self, dex: &str) -> Result<Vec<OpenRow>, &'static str>;
    /// Hyperliquid's perp dex names by index (`perpDexs`; index 0 is the default dex, `""`).
    async fn dex_names(&self) -> Result<Vec<String>, &'static str>;
    async fn submit(&self, body: &Value) -> Result<ExchangeOutcome, String>;
    /// A short wait before reading again.
    async fn settle(&self);
}

/// A plain refusal: nothing was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub state: &'static str,
    pub sentence: String,
    pub next: Option<String>,
}

fn refuse(state: &'static str, sentence: impl Into<String>) -> Refusal {
    Refusal {
        state,
        sentence: sentence.into(),
        next: None,
    }
}

fn busy() -> Refusal {
    refuse(
        "busy",
        "Hyperliquid is busy right now. Try again in a minute; nothing was placed.",
    )
}

/// Everything the flow is allowed to rely on that does not come from the
/// exchange.
pub(crate) struct Authority<'a> {
    /// The Hyperliquid account (the Safe). Keys the per-market lock and is bound into every preview id.
    pub account: Address,
    /// The Safe's chain (HyperEVM, 999). Bound into every preview id.
    pub chain_id: u64,
    /// `declared_protective_orders` over the Safe's TRUSTED packages only
    /// (pinned curator, perp prototypes in the composed root; see
    /// [`trusted_declaration`]).
    pub declared: Result<Option<ProtectiveOrders>, &'static str>,
    /// The perp markets protection may be placed on: the trusted package's prototypes in the composed
    /// root, plus the markets the root binds under that package's perp instruction.
    pub covered_assets: Vec<u32>,
    /// The markets the trusted package itself lists. Its `market_slippage_bps` applies to these; a
    /// covered market not listed takes `unlisted_market_slippage_bps`.
    pub listed_assets: Vec<u32>,
    /// Orbit's operator, already checked to be the signing key's address.
    pub operator: Address,
    /// Stop switch, pause and mandate. Called at the start of every call and
    /// again immediately before anything is sent.
    pub gates: &'a (dyn Fn() -> Result<(), Refusal> + Send + Sync),
    /// The clock, read at each step that needs it (registration check,
    /// signing) rather than once per call.
    pub now: &'a (dyn Fn() -> u64 + Send + Sync),
    /// The owner's stop-loss allowance for this Safe, if set.
    pub owner_stop_slippage_bps: Option<u32>,
    /// While paused, a new order is placed and no older one is cancelled for it.
    pub(super) pause: Asks<'a>,
}

/// Older orders of the same kinds that stay, and the pause they stay for.
#[derive(Clone, Debug)]
pub(super) struct Kept {
    rows: Vec<OpenRow>,
    pause: Pause,
}

/// What would be placed, in words and in orders.
#[derive(Clone, Debug)]
pub(crate) struct Preview {
    pub coin: String,
    pub asset: u32,
    pub orders: Vec<ProtectiveOrder>,
    pub grouping: ProtectiveGrouping,
    /// Existing protective orders of the same kinds, cancelled once the new
    /// ones read back.
    pub replaces: Vec<OpenRow>,
    /// Those that stay instead: `replaces` is empty then.
    pub(super) kept: Option<Kept>,
    slippage: Option<StopSlippage>,
    /// Every oid on the book when the preview was made.
    pub book_oids: std::collections::BTreeSet<u64>,
    pub in_words: String,
    /// Binds the confirm to exactly this preview. See [`preview_id`].
    pub id: String,
}

/// The id a confirm must carry: `<issued_ms>-<hash>`.
///
/// The hash covers everything the confirm would do and who it would do it for: the Safe (the
/// Hyperliquid account), Orbit's operator and the chain; the exact packed orders (market, side,
/// size, prices, kinds, grouping); the oids it would cancel as replaced; and the package
/// declaration (kinds, grouping, curator slippage). Any change between the preview and the
/// confirm changes the id.
///
/// `issued_ms` is the moment of the preview. It makes every preview's id distinct, so that "this id
/// was already used" (see [`SpentPreviews`]) never blocks the same request made again later; the
/// confirm reads it back out of the id it is given.
fn preview_id(
    auth: &Authority<'_>,
    issued_ms: u64,
    coin: &str,
    asset: u32,
    packed: &crate::hl_exchange::Pack,
    replaces: &[u64],
    declared: &ProtectiveOrders,
    slippage: Option<StopSlippage>,
) -> String {
    let mut data = b"orbit-protect-v2\n".to_vec();
    bind(&mut data, auth, issued_ms, coin, asset);
    data.extend(crate::hl_exchange::pack(packed));
    let mut replaces = replaces.to_vec();
    replaces.sort_unstable();
    data.extend((replaces.len() as u64).to_be_bytes());
    for oid in replaces {
        data.extend(oid.to_be_bytes());
    }
    data.extend(serde_json::to_vec(declared).unwrap_or_default());
    // The allowance in use and its source are what the words showed.
    data.extend(serde_json::to_vec(&slippage).unwrap_or_default());
    format!("{issued_ms}-{:#x}", alloy::primitives::keccak256(data))
}

/// For cancels: who, where, and the exact oids it would cancel.
fn cancel_preview_id(
    auth: &Authority<'_>,
    issued_ms: u64,
    coin: &str,
    asset: u32,
    oids: &[u64],
) -> String {
    let mut data = b"orbit-unprotect-v2\n".to_vec();
    bind(&mut data, auth, issued_ms, coin, asset);
    let mut oids = oids.to_vec();
    oids.sort_unstable();
    data.extend((oids.len() as u64).to_be_bytes());
    for oid in oids {
        data.extend(oid.to_be_bytes());
    }
    format!("{issued_ms}-{:#x}", alloy::primitives::keccak256(data))
}

/// The account, the operator and the chain, then the moment and market.
fn bind(data: &mut Vec<u8>, auth: &Authority<'_>, issued_ms: u64, coin: &str, asset: u32) {
    data.extend(auth.account.as_slice());
    data.extend(auth.operator.as_slice());
    data.extend(auth.chain_id.to_be_bytes());
    data.extend(issued_ms.to_be_bytes());
    data.extend(coin.as_bytes());
    data.push(0);
    data.extend(asset.to_be_bytes());
}

/// The preview moment a confirm's id claims; `None` for anything that is not
/// an id this module issued.
fn issued_of(id: &str) -> Option<u64> {
    let (ms, hash) = id.split_once('-')?;
    (hash.len() == 66 && hash.starts_with("0x")).then_some(())?;
    ms.parse().ok()
}

/// A preview is SPENT the moment Orbit is about to send for it, whatever
/// the outcome, and the record is on disk so it survives a restart. A second
/// confirm with the same id is refused even if the exchange's order list
/// still lags behind the first send. One file per Safe; the newest 4096 ids
/// are kept (each id is unique to its preview moment, so a pruned id can
/// only be one from long ago).
pub(crate) struct SpentPreviews {
    path: std::path::PathBuf,
}

impl SpentPreviews {
    pub(crate) fn at(path: std::path::PathBuf) -> Self {
        Self { path }
    }

    /// Record `id` as used. `Err` refuses the send: the id was used before,
    /// or the record cannot be read or written (unprovable, so not sent).
    fn claim(&self, id: &str, now_ms: u64) -> Result<(), Refusal> {
        static CLAIMING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _c = CLAIMING.lock().unwrap_or_else(|e| e.into_inner());
        let not_recorded = || {
            refuse(
                "not_recorded",
                "Orbit couldn't record that this preview is being used, so it sent nothing. Try again in a minute.",
            )
        };
        let mut used: std::collections::BTreeMap<String, u64> = match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| not_recorded())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => return Err(not_recorded()),
        };
        if used.contains_key(id) {
            return Err(Refusal {
                state: "already_used",
                sentence: "This preview was already used, so Orbit did nothing. Check its result, or preview again.".into(),
                next: Some("check the open orders; to do something new, call the tool again WITHOUT preview_id".into()),
            });
        }
        used.insert(id.to_owned(), now_ms);
        while used.len() > 4096 {
            let Some(oldest) = used
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            used.remove(&oldest);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| not_recorded())?;
        }
        let bytes = serde_json::to_vec(&used).map_err(|_| not_recorded())?;
        crate::perms::write_private(&self.path, &bytes).map_err(|_| not_recorded())?;
        // Read it back: the whole point is that it is provably recorded.
        match std::fs::read(&self.path).ok().and_then(|b| {
            serde_json::from_slice::<std::collections::BTreeMap<String, u64>>(&b).ok()
        }) {
            Some(back) if back.contains_key(id) => Ok(()),
            _ => Err(not_recorded()),
        }
    }
}

fn changed() -> Refusal {
    Refusal {
        state: "changed",
        sentence: "Things changed since the preview, so Orbit did nothing. Preview again to see what it would do now.".into(),
        next: Some("call the tool again WITHOUT preview_id, show the new in_words, and confirm with the new preview_id".into()),
    }
}

/// One place/cancel at a time per (account, market), so a re-sent confirm waits and then sees
/// the first one's orders (and its id no longer matches). No timeout of its own.
type MarketLocks =
    std::collections::BTreeMap<(Address, String), std::sync::Arc<tokio::sync::Mutex<()>>>;
static MARKET_LOCKS: std::sync::Mutex<MarketLocks> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn market_lock(account: Address, coin: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    let mut locks = MARKET_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    // Drop entries nobody holds (only the map refers to them), so the map stays as small as the
    // work in flight.
    locks.retain(|_, l| std::sync::Arc::strong_count(l) > 1);
    locks.entry((account, coin.to_owned())).or_default().clone()
}

/// For tests: whether the lock map lists this key, without changing it.
#[cfg(test)]
pub(crate) fn market_lock_is_listed(account: Address, coin: &str) -> bool {
    MARKET_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(account, coin.to_owned()))
}

/// `HYPE`, `hype-perp` → `HYPE`. A HIP-3 market is named as Hyperliquid lists it, `xyz:NVDA`
/// (`XYZ:nvda-perp` reads the same): a lowercase dex, a colon, an uppercase coin. Whether that
/// market is one this Safe may protect is the permissions' to say (`covered_assets`), and only a
/// declared dex's markets are in them.
pub(crate) fn coin_of(market: &str) -> Option<String> {
    if let Some((dex, coin)) = market.trim().split_once(':') {
        let coin = coin.to_ascii_uppercase();
        let coin = coin.strip_suffix("-PERP").unwrap_or(&coin);
        return crate::writes::in_words::hip3_market_symbol(&format!(
            "{}:{coin}",
            dex.to_ascii_lowercase()
        ));
    }
    let upper = market.trim().to_ascii_uppercase();
    let coin = upper.strip_suffix("-PERP").unwrap_or(&upper);
    (!coin.is_empty() && coin.len() <= 16 && coin.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| coin.to_owned())
}

fn kind_name(kind: ProtectiveKind) -> &'static str {
    match kind {
        ProtectiveKind::StopLoss => "stop-loss",
        ProtectiveKind::TakeProfit => "take-profit",
    }
}

fn kinds_of(declared: &ProtectiveOrders) -> &'static str {
    match (
        declared.allows(ProtectiveKind::StopLoss),
        declared.allows(ProtectiveKind::TakeProfit),
    ) {
        (true, false) => "stop-loss",
        (false, true) => "take-profit",
        _ => "stop-loss and take-profit",
    }
}

/// The words for one order (restate every action in plain words).
/// `subject` is the coin for the first sentence and "it" after that.
fn sentence(
    order: &ProtectiveOrder,
    subject: &str,
    coin: &str,
    long: bool,
    slippage: Option<StopSlippage>,
) -> String {
    let trigger = order.trigger_price().dollars();
    let moves = match (order.kind(), long) {
        (ProtectiveKind::StopLoss, true) | (ProtectiveKind::TakeProfit, false) => "falls",
        _ => "rises",
    };
    let act = if long {
        format!("sell your whole {} {coin} long", order.size().as_str())
    } else {
        format!("buy back your whole {} {coin} short", order.size().as_str())
    };
    match order.worst_price() {
        Some(worst) => match slippage {
            Some(s) => format!(
                "If {subject} {moves} to {trigger}, {act} at market (worst {}, {} past the trigger: {}).",
                worst.dollars(),
                percent(s.bps),
                s.source.words()
            ),
            None => format!(
                "If {subject} {moves} to {trigger}, {act} at market (worst {}).",
                worst.dollars()
            ),
        },
        None => format!(
            "If {subject} {moves} to {trigger}, {act} at {trigger} or better. If the price moves past {trigger} quickly, it may not fill."
        ),
    }
}

fn words(
    orders: &[ProtectiveOrder],
    replaces: &[OpenRow],
    kept: Option<&Kept>,
    coin: &str,
    long: bool,
    slippage: Option<StopSlippage>,
) -> String {
    let mut parts = vec![];
    for (i, order) in orders.iter().enumerate() {
        let subject = if i == 0 { coin } else { "it" };
        parts.push(sentence(order, subject, coin, long, slippage));
    }
    for old in replaces {
        if let (Some(kind), Some(px)) = (old.kind, &old.trigger_px) {
            parts.push(format!(
                "This replaces your {} at {}.",
                kind_name(kind),
                px.dollars()
            ));
        }
    }
    if let Some(Kept { rows, pause }) = kept {
        let why = hl_pause::stays_because(*pause);
        for old in rows {
            if let (Some(kind), Some(px)) = (old.kind, &old.trigger_px) {
                let (kind, at) = (kind_name(kind), px.dollars());
                parts.push(format!("Your {kind} at {at} stays as well, because {why}."));
            }
        }
    }
    parts.push("These orders can only close this position, never open or add to one.".into());
    parts.join(" ")
}

/// Registration of Orbit's key on this account, in the existing words.
pub(crate) async fn registration<V: Venue>(venue: &V, auth: &Authority<'_>) -> Result<(), Refusal> {
    let agents = venue.agents().await.map_err(|_| busy())?;
    crate::hl_agent::operator_is_registered(&agents, auth.operator, (auth.now)())
        .map(|_| ())
        .map_err(|why| Refusal {
            state: "signer_not_registered",
            sentence: why,
            next: Some(
                "prepare_hyperliquid_signer registers Orbit's wallet in one owner-approved Safe transaction (the step you may have done before). After that, protection needs no wallet."
                    .into(),
            ),
        })
}

/// A trigger already crossed would fire at once. Exact comparison with the mark.
fn crossed_check(
    orders: &[ProtectiveOrder],
    long: bool,
    mark: &WireDecimal,
    coin: &str,
) -> Result<(), Refusal> {
    for order in orders {
        let trigger = order.trigger_price();
        let crossed = match (order.kind(), long) {
            (ProtectiveKind::StopLoss, true) | (ProtectiveKind::TakeProfit, false) => {
                trigger.value_cmp(mark).is_ge()
            }
            _ => trigger.value_cmp(mark).is_le(),
        };
        if crossed {
            return Err(refuse(
                "already_crossed",
                format!(
                    "{coin} is at {} now, so a {} at {} would close your position right away. Nothing was placed; if you want out now, use close instead.",
                    mark.dollars(),
                    kind_name(order.kind()),
                    trigger.dollars()
                ),
            ));
        }
    }
    Ok(())
}

/// Build what would be placed, from reads made now. Every refusal sends
/// nothing.
pub(crate) async fn preview<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    req: &Request,
) -> Result<Preview, Refusal> {
    preview_at(venue, auth, req, (auth.now)()).await
}

/// [`preview`] as of a given preview moment (the confirm rebuilds with the
/// moment its id names).
async fn preview_at<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    req: &Request,
    issued_ms: u64,
) -> Result<Preview, Refusal> {
    (auth.gates)()?;
    let declared = match &auth.declared {
        Ok(Some(d)) => d,
        // An untrusted declaration is absent, in the same words.
        Ok(None) => {
            return Err(refuse(
                "needs_package",
                "Stop-loss and take-profit need Hyperliquid package 0.1.6 or later, which isn't installed for this Safe yet. Nothing was placed.",
            ));
        }
        Err("packages_unreadable") => {
            return Err(refuse(
                "packages_unreadable",
                "Orbit couldn't read which packages are installed for this Safe, so it placed nothing.",
            ));
        }
        Err(_) => {
            return Err(refuse(
                "package_conflict",
                "Your installed Hyperliquid packages describe stop-loss and take-profit differently, so Orbit won't place either. Nothing was placed.",
            ));
        }
    };
    let grouping = ProtectiveGrouping::from_declared(&declared.grouping).ok_or_else(|| {
        refuse(
            "package_conflict",
            "Your Hyperliquid package describes stop-loss and take-profit in a way Orbit doesn't place. Nothing was placed.",
        )
    })?;
    let Some(coin) = coin_of(&req.market) else {
        return Err(refuse(
            "market_not_covered",
            "Name the market as it appears on Hyperliquid, for example HYPE. Nothing was placed.",
        ));
    };
    let mut asked = vec![];
    for (kind, price) in [
        (ProtectiveKind::StopLoss, &req.stop_loss),
        (ProtectiveKind::TakeProfit, &req.take_profit),
    ] {
        if let Some(text) = price {
            if !declared.allows(kind) {
                return Err(refuse(
                    "kind_not_allowed",
                    format!(
                        "Your Hyperliquid package allows only {} orders. Nothing was placed.",
                        kinds_of(declared)
                    ),
                ));
            }
            let price = WireDecimal::parse(text.trim()).map_err(|why| refuse("bad_price", why))?;
            asked.push((kind, price));
        }
    }
    if asked.is_empty() {
        return Err(refuse(
            "nothing_asked",
            "Give a stop-loss price, a take-profit price, or both. Nothing was placed.",
        ));
    }

    let market = venue.market(&coin).await.map_err(|_| busy())?;
    let Some(market) = market.filter(|m| auth.covered_assets.contains(&m.asset)) else {
        return Err(refuse(
            "market_not_covered",
            format!(
                "{coin} isn't one of the markets this Safe's permissions let it trade, so Orbit can't protect it. Nothing was placed."
            ),
        ));
    };
    registration(venue, auth).await?;

    // THE ONLY SOURCE OF SIDE AND SIZE.
    // An unreadable answer is UNKNOWN: it is never read as "no position".
    let unreadable = || {
        refuse(
            "position_unreadable",
            format!(
                "Hyperliquid's answer about your {coin} position couldn't be read, so Orbit placed nothing. Try again in a minute."
            ),
        )
    };
    let signed = match venue.position(&coin).await {
        Ok(s) => s,
        Err("position_unreadable") => return Err(unreadable()),
        Err(_) => return Err(busy()),
    };
    let Some(signed) = signed else {
        return Err(refuse(
            "no_position",
            format!("You have no open {coin} position to protect. Nothing was placed."),
        ));
    };
    let position = PositionToGuard::from_signed_size(market.asset, &signed, market.sz_decimals)
        .map_err(|_| unreadable())?;
    let long = position.is_long();

    // The agent's value for this order, then the owner's, then the package's suggestion (its
    // listed-market value for a market it lists, its unlisted-market default otherwise); none of
    // them: a limit at the trigger.
    let wants_stop = asked.iter().any(|(k, _)| *k == ProtectiveKind::StopLoss);
    if let Some(bps) = req.stop_market_slippage_bps {
        if !wants_stop {
            return Err(refuse(
                "bad_slippage",
                "A stop-loss allowance applies only to a stop-loss: pass stop_loss_price with it. Nothing was placed.",
            ));
        }
        readable_slippage(bps).map_err(|why| refuse("bad_slippage", why))?;
    }
    let slippage = stop_slippage(
        req.stop_market_slippage_bps,
        auth.owner_stop_slippage_bps
            .filter(|b| readable_slippage(*b).is_ok()),
        declared
            .market_slippage_bps
            .filter(|_| auth.listed_assets.contains(&market.asset)),
        declared
            .unlisted_market_slippage_bps
            .filter(|_| !auth.listed_assets.contains(&market.asset)),
    )
    .filter(|_| wants_stop);
    let mut orders = vec![];
    for (kind, trigger) in asked {
        orders.push(
            ProtectiveOrder::guarding(&position, kind, trigger, slippage.map(|s| s.bps))
                .map_err(|why| refuse("bad_price", why))?,
        );
    }
    crossed_check(&orders, long, &market.mark, &coin)?;

    let book = venue
        .open_orders(dex_of_coin(&coin))
        .await
        .map_err(|_| busy())?;
    let book_oids = book.iter().map(|r| r.oid).collect();
    let replaces: Vec<OpenRow> = book
        .into_iter()
        .filter(|r| r.is_protective_on(&coin) && orders.iter().any(|o| Some(o.kind()) == r.kind))
        .collect();
    // Asked only where there is an older order. The id covers `replaces`, so a pause that starts or
    // ends before the yes needs a new preview.
    let pause = if replaces.is_empty() {
        Pause::Off
    } else {
        auth.pause.either().await
    };
    let (replaces, kept) = match pause {
        Pause::Off => (replaces, None),
        pause => (
            vec![],
            Some(Kept {
                rows: replaces,
                pause,
            }),
        ),
    };
    let in_words = words(&orders, &replaces, kept.as_ref(), &coin, long, slippage);
    let packed = ProtectiveAction::Place {
        orders: orders.clone(),
        grouping,
    }
    .to_pack()
    .map_err(|why| refuse("bad_price", why))?;
    let id = preview_id(
        auth,
        issued_ms,
        &coin,
        market.asset,
        &packed,
        &replaces.iter().map(|r| r.oid).collect::<Vec<_>>(),
        declared,
        slippage,
    );
    Ok(Preview {
        coin,
        asset: market.asset,
        orders,
        grouping,
        replaces,
        kept,
        slippage,
        book_oids,
        in_words,
        id,
    })
}

/// One order of a placement and what the read-back showed for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Leg {
    pub kind: ProtectiveKind,
    pub trigger: String,
    /// `placed` | `not_in_place` | `unconfirmed`
    pub state: &'static str,
    pub oid: Option<u64>,
    /// The exchange's own per-order reason, when it gave one.
    pub reason: Option<String>,
}

/// What a confirm call did.
#[derive(Clone, Debug)]
pub(crate) struct PlaceOutcome {
    pub preview: Preview,
    /// `placed` (every leg read back) | `partly_placed` (some legs read back,
    /// others read back absent) | `not_in_place` (read back, none there) |
    /// `unconfirmed` (could not be read back, or the send's fate is unknown;
    /// orders MAY be resting) | `rejected` | `busy`
    pub state: &'static str,
    pub reason: Option<String>,
    /// One per order, in order.
    pub legs: Vec<Leg>,
    /// Old orders cancelled after the new ones read back.
    pub replaced: Vec<u64>,
    /// Old orders the replacement could not confirm cancelled: they may
    /// still rest next to the new ones (both reduce-only).
    pub replace_left: Vec<u64>,
    /// The pause they were left for, without a try to cancel them.
    pub(super) left_for: Option<Pause>,
    pub nonce_ms: u64,
    pub connection_id: alloy::primitives::B256,
    pub response: Value,
}

impl PlaceOutcome {
    pub fn oids(&self) -> Vec<u64> {
        self.legs.iter().filter_map(|l| l.oid).collect()
    }
}

/// The exchange's per-order statuses, aligned with the orders sent.
pub(crate) fn order_reason(raw: &Value, index: usize) -> Option<String> {
    raw["response"]["data"]["statuses"]
        .get(index)?
        .get("error")?
        .as_str()
        .map(|e| e.chars().take(160).collect())
}

fn matches_placed(row: &OpenRow, coin: &str, order: &ProtectiveOrder) -> bool {
    row.is_protective_on(coin)
        && row.is_buy == order.is_buy()
        && row.kind == Some(order.kind())
        && row
            .trigger_px
            .as_ref()
            .is_some_and(|t| t.value_cmp(order.trigger_price()).is_eq())
}

/// Places the protection exactly as previewed, reads it back, then cancels what it replaces.
/// `expected_id` is the preview's id.
pub(crate) async fn place<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    req: &Request,
    expected_id: &str,
    spent: &SpentPreviews,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
) -> Result<PlaceOutcome, Refusal> {
    let (Some(coin), Some(issued_ms)) = (coin_of(&req.market), issued_of(expected_id)) else {
        return Err(changed());
    };
    let lock = market_lock(auth.account, &coin);
    let _serial = lock.lock().await;
    let preview = preview_at(venue, auth, req, issued_ms).await?;
    if preview.id != expected_id {
        return Err(changed());
    }
    let action = ProtectiveAction::Place {
        orders: preview.orders.clone(),
        grouping: preview.grouping,
    };
    let signed = crate::hl_agent::sign_protective_action(
        &action,
        &crate::hl_agent::JustRead::default(),
        signer,
        nonces,
        (auth.now)(),
    )
    .await
    .map_err(|why| refuse("not_signed", why))?;
    // Immediately before the send: the local gates again, and a fresh mark for the crossed check.
    (auth.gates)()?;
    let long = !preview.orders[0].is_buy();
    match venue.market(&coin).await {
        Ok(Some(m)) if m.asset == preview.asset => {
            crossed_check(&preview.orders, long, &m.mark, &coin)?
        }
        _ => return Err(busy()),
    }
    // Spent from here on, whatever the send's outcome.
    spent.claim(&preview.id, (auth.now)())?;
    // Until a read proves otherwise, the fate of a sent order is unknown.
    let unconfirmed_legs = |orders: &[ProtectiveOrder]| -> Vec<Leg> {
        orders
            .iter()
            .map(|o| Leg {
                kind: o.kind(),
                trigger: o.trigger_price().as_str().to_owned(),
                state: "unconfirmed",
                oid: None,
                reason: None,
            })
            .collect()
    };
    let mut out = PlaceOutcome {
        legs: unconfirmed_legs(&preview.orders),
        preview,
        state: "unconfirmed",
        reason: None,
        replaced: vec![],
        replace_left: vec![],
        left_for: None,
        nonce_ms: signed.nonce_ms,
        connection_id: signed.connection_id,
        response: Value::Null,
    };
    let outcome = match venue.submit(&signed.body).await {
        Ok(o) => o,
        Err(_) => return Ok(out),
    };
    out.response = outcome.raw.clone();
    match outcome.status {
        "ok" => {}
        "busy" => {
            out.state = "busy";
            out.legs.iter_mut().for_each(|l| l.state = "not_in_place");
            return Ok(out);
        }
        "rejected" => {
            out.state = "rejected";
            out.reason = outcome.reason;
            out.legs.iter_mut().for_each(|l| l.state = "not_in_place");
            return Ok(out);
        }
        _ => return Ok(out),
    }
    // Success is the read-back, per leg. Two reads, a moment apart. Nothing
    // is ever re-sent from here.
    let mut found: Vec<Option<u64>> = vec![None; out.preview.orders.len()];
    let mut read_ok = false;
    for attempt in 0..2 {
        if attempt > 0 {
            venue.settle().await;
        }
        let Ok(book) = venue.open_orders(dex_of_coin(&out.preview.coin)).await else {
            continue;
        };
        read_ok = true;
        let mut taken = std::collections::BTreeSet::new();
        found = out
            .preview
            .orders
            .iter()
            .map(|o| {
                let hit = book.iter().find(|r| {
                    !out.preview.book_oids.contains(&r.oid)
                        && !taken.contains(&r.oid)
                        && matches_placed(r, &out.preview.coin, o)
                })?;
                taken.insert(hit.oid);
                Some(hit.oid)
            })
            .collect();
        if found.iter().all(Option::is_some) {
            break;
        }
    }
    if !read_ok {
        return Ok(out);
    }
    for (i, leg) in out.legs.iter_mut().enumerate() {
        leg.oid = found[i];
        leg.state = if found[i].is_some() {
            "placed"
        } else {
            "not_in_place"
        };
        leg.reason = order_reason(&outcome.raw, i);
    }
    let placed: Vec<ProtectiveKind> = out
        .legs
        .iter()
        .filter(|l| l.state == "placed")
        .map(|l| l.kind)
        .collect();
    out.state = match placed.len() {
        0 => "not_in_place",
        n if n == out.legs.len() => "placed",
        _ => "partly_placed",
    };
    if out.state == "not_in_place" {
        out.reason = out.legs.iter().find_map(|l| l.reason.clone());
    }
    // Only now, and only for the kinds that read back, the old ones go.
    let of_placed = |rows: &[OpenRow]| -> Vec<u64> {
        rows.iter()
            .filter(|r| r.kind.is_some_and(|k| placed.contains(&k)))
            .map(|r| r.oid)
            .collect()
    };
    if let Some(kept) = &out.preview.kept {
        out.replace_left = of_placed(&kept.rows);
        out.left_for = Some(kept.pause);
    }
    let old = of_placed(&out.preview.replaces);
    // Paused since the preview was built again: they stay too, and the words no longer say that
    // they go.
    let pause = auth.pause.own();
    if !old.is_empty() && pause != Pause::Off {
        let p = &mut out.preview;
        p.in_words = words(&p.orders, &[], None, &p.coin, long, p.slippage);
        out.replace_left = old;
        out.left_for = Some(pause);
    } else if !old.is_empty() {
        let (coin, asset) = (out.preview.coin.clone(), out.preview.asset);
        match cancel_rows(venue, auth, &coin, asset, &old, signer, nonces).await {
            Ok(done) => out.replaced = done,
            Err(_) => out.replace_left = old,
        }
    }
    Ok(out)
}

/// Which protection to cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    StopLoss,
    TakeProfit,
    Both,
}

impl Which {
    fn covers(self, kind: Option<ProtectiveKind>) -> bool {
        match self {
            Self::Both => kind.is_some(),
            Self::StopLoss => kind == Some(ProtectiveKind::StopLoss),
            Self::TakeProfit => kind == Some(ProtectiveKind::TakeProfit),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CancelOutcome {
    /// `cancelled` (read back gone) | `nothing_to_cancel` | `still_resting`
    /// (read back, still there) | `unconfirmed` (fate unknown) | `rejected` |
    /// `busy` | `position_still_open` | `position_unreadable` |
    /// `registry_unreadable` | `stopped` | `paused` | `signer_not_registered`
    pub state: &'static str,
    pub oids: Vec<u64>,
    pub in_words: String,
    pub reason: Option<String>,
}

/// Cancel exactly these orders and read the book back.
///
/// The scope's "just read" set is built here from a fresh book read, filtered to this market's
/// resting reduce-only triggers, so the layer-2 check can refuse an oid a caller names wrongly
/// (the owner's own resting limit order, another market's order).
pub(crate) async fn cancel_rows<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    coin: &str,
    asset: u32,
    oids: &[u64],
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
) -> Result<Vec<u64>, &'static str> {
    // `asset` is the market read for `coin`; the just-read set is ONLY what
    // the book shows now as this market's resting reduce-only triggers.
    let book = venue
        .open_orders(dex_of_coin(coin))
        .await
        .map_err(|_| "busy")?;
    let just_read = crate::hl_agent::JustRead::from_rows(
        book.iter()
            .filter(|r| r.is_protective_on(coin))
            .map(|r| (asset, r.oid)),
    );
    let rows: Vec<(u32, u64)> = oids.iter().map(|oid| (asset, *oid)).collect();
    let action = ProtectiveAction::Cancel {
        cancels: rows
            .iter()
            .map(|(asset, oid)| CancelProtective {
                asset: *asset,
                oid: *oid,
            })
            .collect(),
    };
    let signed =
        crate::hl_agent::sign_protective_action(&action, &just_read, signer, nonces, (auth.now)())
            .await
            .map_err(|_| "not_signed")?;
    // The gates once more, immediately before the send.
    (auth.gates)().map_err(|r| r.state)?;
    let outcome = venue
        .submit(&signed.body)
        .await
        .map_err(|_| "unconfirmed")?;
    match outcome.status {
        "ok" => {}
        "busy" => return Err("busy"),
        "rejected" => return Err("rejected"),
        // A 5xx: the cancel may or may not have happened.
        _ => return Err("unconfirmed"),
    }
    let mut read_ok = false;
    for attempt in 0..2 {
        if attempt > 0 {
            venue.settle().await;
        }
        let Ok(book) = venue.open_orders(dex_of_coin(coin)).await else {
            continue;
        };
        read_ok = true;
        if !book
            .iter()
            .any(|r| rows.iter().any(|(_, oid)| *oid == r.oid))
        {
            return Ok(rows.iter().map(|(_, oid)| *oid).collect());
        }
    }
    Err(if read_ok {
        "still_resting"
    } else {
        "unconfirmed"
    })
}

fn cancel_words(rows: &[OpenRow], coin: &str) -> String {
    let named: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            Some(format!(
                "your {} at {}",
                kind_name(r.kind?),
                r.trigger_px.as_ref()?.dollars()
            ))
        })
        .collect();
    if named.is_empty() {
        format!("There is no stop-loss or take-profit on {coin} to cancel.")
    } else {
        format!(
            "Cancel {} on {coin}. Your position stays open, without that protection.",
            named.join(" and ")
        )
    }
}

/// What a cancel preview shows, and the id its confirm must carry.
#[derive(Clone, Debug)]
pub(crate) struct CancelPreview {
    pub coin: String,
    pub asset: u32,
    pub rows: Vec<OpenRow>,
    pub in_words: String,
    pub id: String,
}

/// The rows a cancel would name, read now.
pub(crate) async fn cancel_preview<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    market: &str,
    which: Which,
) -> Result<CancelPreview, Refusal> {
    cancel_preview_at(venue, auth, market, which, (auth.now)()).await
}

async fn cancel_preview_at<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    market: &str,
    which: Which,
    issued_ms: u64,
) -> Result<CancelPreview, Refusal> {
    (auth.gates)()?;
    let Some(coin) = coin_of(market) else {
        return Err(refuse(
            "market_not_covered",
            "Name the market as it appears on Hyperliquid, for example HYPE. Nothing was cancelled.",
        ));
    };
    registration(venue, auth).await?;
    let Some(market) = venue.market(&coin).await.map_err(|_| busy())? else {
        return Err(refuse(
            "market_not_covered",
            format!("Hyperliquid has no {coin} market. Nothing was cancelled."),
        ));
    };
    let rows: Vec<OpenRow> = venue
        .open_orders(dex_of_coin(&coin))
        .await
        .map_err(|_| busy())?
        .into_iter()
        .filter(|r| r.is_protective_on(&coin) && which.covers(r.kind))
        .collect();
    let in_words = cancel_words(&rows, &coin);
    let id = cancel_preview_id(
        auth,
        issued_ms,
        &coin,
        market.asset,
        &rows.iter().map(|r| r.oid).collect::<Vec<_>>(),
    );
    Ok(CancelPreview {
        coin,
        asset: market.asset,
        rows,
        in_words,
        id,
    })
}

/// Owner-asked cancel, exactly as previewed. Needs no package (leftovers must stay cancellable)
/// and no mandate; the stop switch and the pause still apply.
pub(crate) async fn cancel<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    market: &str,
    which: Which,
    expected_id: &str,
    spent: &SpentPreviews,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
) -> Result<CancelOutcome, Refusal> {
    let (Some(coin), Some(issued_ms)) = (coin_of(market), issued_of(expected_id)) else {
        return Err(changed());
    };
    let lock = market_lock(auth.account, &coin);
    let _serial = lock.lock().await;
    let p = cancel_preview_at(venue, auth, market, which, issued_ms).await?;
    if p.id != expected_id {
        return Err(changed());
    }
    if p.rows.is_empty() {
        return Ok(CancelOutcome {
            state: "nothing_to_cancel",
            oids: vec![],
            in_words: p.in_words,
            reason: None,
        });
    }
    // Spent from here on, whatever the send's outcome.
    spent.claim(&p.id, (auth.now)())?;
    let oids: Vec<u64> = p.rows.iter().map(|r| r.oid).collect();
    Ok(
        match cancel_rows(venue, auth, &p.coin, p.asset, &oids, signer, nonces).await {
            Ok(oids) => CancelOutcome {
                state: "cancelled",
                oids,
                in_words: p.in_words,
                reason: None,
            },
            Err(state) => CancelOutcome {
                state,
                oids: vec![],
                in_words: p.in_words,
                reason: None,
            },
        },
    )
}

/// The protective orders Orbit placed, by market, with when it placed them. The post-close
/// cleanup cancels only these, and only those placed before the close. It narrows what may be
/// cancelled; it never stands in for a check.
pub(crate) type Placed = std::collections::BTreeMap<u64, u64>;

/// After Orbit closes a position, cancel the protective orders Orbit placed for it. With
/// `positionTpsl` the exchange should already have done it; this is the backstop.
///
/// Only orders in `ours` (oid → placement ms, from Orbit's own placement record) whose recorded
/// placement AND exchange timestamp are both before `close_ms` are cancelled: never protection
/// placed after the close, never an order Orbit did not place. The close lands on Core a moment
/// after the EVM transaction, so the position is read up to `attempts` times; a position still
/// open (a partial close) keeps its protection, and an unreadable one is unknown, never flat.
///
/// An action can also turn the position round, from long to short or back, without it ever being
/// flat. Then only the orders for the old side go: the ones that can no longer reduce it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn cancel_after_close<V: Venue>(
    venue: &V,
    account: Address,
    coin: &str,
    operator: Address,
    close_ms: u64,
    ours: &Placed,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
    attempts: usize,
    gates: &(dyn Fn() -> Result<(), Refusal> + Send + Sync),
    now: &(dyn Fn() -> u64 + Send + Sync),
) -> CancelOutcome {
    let outcome = |state: &'static str, oids: Vec<u64>| CancelOutcome {
        state,
        oids,
        in_words: String::new(),
        reason: None,
    };
    let auth = Authority {
        account,
        chain_id: 999,
        declared: Ok(None),
        covered_assets: vec![],
        listed_assets: vec![],
        operator,
        gates,
        now,
        owner_stop_slippage_bps: None,
        pause: Asks::Nobody,
    };
    let lock = market_lock(account, coin);
    let _serial = lock.lock().await;
    let leftover = |r: &OpenRow| {
        ours.get(&r.oid).is_some_and(|placed| *placed < close_ms)
            && r.placed_ms.is_some_and(|t| t < close_ms)
    };
    // "Flat" only from a read that SAYS flat.
    let mut seen_open = false;
    let mut flat = false;
    // Whether the position is long now, once it has turned round.
    let mut turned: Option<bool> = None;
    let mut book: Option<Vec<OpenRow>> = None;
    for attempt in 0..attempts.max(1) {
        if attempt > 0 {
            venue.settle().await;
        }
        match venue.position(coin).await {
            Ok(None) => {
                flat = true;
                turned = None;
                break;
            }
            Ok(Some(size)) => {
                seen_open = true;
                let long = is_long(&size);
                if book.is_none() {
                    book = venue.open_orders(dex_of_coin(coin)).await.ok();
                }
                let turned_to = book
                    .iter()
                    .flatten()
                    .any(|r| {
                        r.is_protective_on(coin) && leftover(r) && r.is_for_the_other_side(long)
                    })
                    .then_some(long);
                // Two reads that agree, or the last one: the first can still show the old side.
                if turned_to.is_some() && turned_to == turned {
                    break;
                }
                turned = turned_to;
            }
            Err(_) => {}
        }
    }
    if seen_open && !flat && book.is_none() {
        return outcome("open_orders_unreadable", vec![]);
    }
    if !flat && turned.is_none() {
        return outcome(
            if seen_open {
                "position_still_open"
            } else {
                "position_unreadable"
            },
            vec![],
        );
    }
    let p = match cancel_preview(venue, &auth, coin, Which::Both).await {
        Ok(p) => p,
        Err(r) => {
            let mut out = outcome(r.state, vec![]);
            out.reason = turned.map(|long| {
                let old: Vec<OpenRow> = book
                    .into_iter()
                    .flatten()
                    .filter(|r| {
                        r.is_protective_on(coin) && leftover(r) && r.is_for_the_other_side(long)
                    })
                    .collect();
                turned_words(&old, coin, long, r.state)
            });
            return out;
        }
    };
    let rows: Vec<OpenRow> = p
        .rows
        .into_iter()
        .filter(|r| leftover(r) && turned.is_none_or(|long| r.is_for_the_other_side(long)))
        .collect();
    if rows.is_empty() {
        return outcome("nothing_to_cancel", vec![]);
    }
    // The position again, immediately before the send: still flat, or still on its new side.
    match venue.position(coin).await {
        Ok(None) => {}
        Ok(Some(size)) if turned == Some(is_long(&size)) => {}
        Ok(Some(_)) => return outcome("position_still_open", vec![]),
        Err(_) => return outcome("position_unreadable", vec![]),
    }
    let oids: Vec<u64> = rows.iter().map(|r| r.oid).collect();
    let mut out = match cancel_rows(venue, &auth, &p.coin, p.asset, &oids, signer, nonces).await {
        Ok(oids) => outcome("cancelled", oids),
        Err(state) => outcome(state, vec![]),
    };
    match turned {
        None => out.in_words = cleanup_words(&rows, &p.coin),
        Some(long) => {
            let words = turned_words(&rows, &p.coin, long, out.state);
            if out.state != "cancelled" {
                out.reason = Some(words.clone());
            }
            out.in_words = words;
        }
    }
    out
}

/// Whether a signed position size, as [`Venue::position`] gives it, is a long.
fn is_long(size: &str) -> bool {
    !size.trim_start().starts_with('-')
}

/// Ledger status for each outcome (`reliability::status` constants only).
///
/// Only a read-back makes a row `executed`. An outcome whose effect is
/// unknown is `pending`, never `executed` and never a definite failure, so
/// the ledger cannot say "placed" or "not placed" when neither is known.
/// Placements are recorded one row per leg.
pub(crate) fn recorded_status(state: &str) -> (&'static str, Option<&'static str>) {
    use crate::reliability::status;
    match state {
        "placed" | "cancelled" => (status::EXECUTED, None),
        "unconfirmed" => (status::PENDING, Some("protective_order_not_read_back")),
        "stop_not_placed" => (status::PRECONDITION_MISSING, Some("stop_not_placed")),
        "not_in_place" => (status::PRECONDITION_MISSING, Some("not_in_place")),
        "still_resting" => (status::PRECONDITION_MISSING, Some("still_resting")),
        "busy" => (status::PRECONDITION_MISSING, Some("busy")),
        "stopped" => (status::PRECONDITION_MISSING, Some("stopped")),
        "position_unreadable" => (status::PRECONDITION_MISSING, Some("position_unreadable")),
        "registry_unreadable" => (status::PRECONDITION_MISSING, Some("registry_unreadable")),
        "open_orders_unreadable" => (status::PRECONDITION_MISSING, Some("open_orders_unreadable")),
        "signer_not_registered" => (status::PRECONDITION_MISSING, Some("signer_not_registered")),
        _ => (status::PRECONDITION_MISSING, Some("rejected")),
    }
}

/// Which cleanup outcomes go in the ledger: everything except the two that mean "there was
/// nothing for Orbit to do".
pub(crate) fn close_cleanup_is_recorded(state: &str) -> bool {
    !matches!(state, "nothing_to_cancel" | "position_still_open")
}

/// The words for a placement, leg by leg.
pub(crate) fn place_words(out: &PlaceOutcome) -> String {
    let leg_words = |leg: &Leg| {
        let at = WireDecimal::parse(&leg.trigger)
            .map(|t| t.dollars())
            .unwrap_or_else(|_| leg.trigger.clone());
        match leg.state {
            "placed" => format!("Your {} at {at} is in place.", kind_name(leg.kind)),
            "not_in_place" => format!(
                "Your {} at {at} is NOT in place{}.",
                kind_name(leg.kind),
                leg.reason
                    .as_deref()
                    .map(|r| format!(": Hyperliquid said \"{r}\""))
                    .unwrap_or_default()
            ),
            _ => format!(
                "Orbit can't confirm whether your {} at {at} is in place.",
                kind_name(leg.kind)
            ),
        }
    };
    let left = if out.replace_left.is_empty() {
        String::new()
    } else if let Some(pause) = out.left_for {
        format!(
            " Your previous order stays as well, because {}. That order can only close this position.",
            hl_pause::stays_because(pause)
        )
    } else {
        " Your previous order could not be confirmed cancelled, so it may still be there too; it can only close this position.".into()
    };
    match out.state {
        // The preview's words named them already.
        "placed" if out.preview.kept.is_some() => format!("Done. {}", out.preview.in_words),
        "placed" => format!("Done. {}{left}", out.preview.in_words),
        "partly_placed" => format!(
            "{} Orbit did not try again.{left}",
            out.legs.iter().map(leg_words).collect::<Vec<_>>().join(" ")
        ),
        "not_in_place" => format!(
            "Hyperliquid answered, but the orders aren't on your account, so nothing is in place.{}",
            out.reason
                .as_deref()
                .map(|r| format!(" Hyperliquid said: {r}"))
                .unwrap_or_default()
        ),
        "unconfirmed" => "Orbit sent the order but couldn't confirm it on Hyperliquid, so it may or may not be in place. Check your open orders before asking again; Orbit did not send it twice.".into(),
        "rejected" => format!(
            "Hyperliquid refused the order, so nothing is in place.{}",
            out.reason
                .as_deref()
                .map(|r| format!(" {r}"))
                .unwrap_or_default()
        ),
        "busy" => "Hyperliquid is busy right now, so nothing was placed. Try again in a minute.".into(),
        _ => "Hyperliquid could not be reached, so nothing is confirmed in place. Check your open orders before trying again.".into(),
    }
}

// ── trust in the declaration ───────────────────────────────────────────────

/// One perp market the Safe's composed root binds under a perps template package's
/// `hyperliquid-perp` instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BoundMarket {
    /// The package the position came from (`package:<id>` in the composed
    /// doc).
    pub package_id: String,
    pub position_id: String,
    pub asset: u32,
}

/// The perp markets bound in the root `lib` holds, from the composed document that produced
/// exactly that root (`positions`). A market counts only when the root itself carries it: at
/// least one `hyperliquid` instruction sits at its position, and every one there commits to the
/// market's asset in its instruction state. Anything that doesn't check out is left out, so the
/// market stays refused.
pub(crate) fn bound_markets(
    lib: &crate::instructions::InstructionLibrary,
    positions: &[crate::compose::CaliberPosition],
) -> Vec<BoundMarket> {
    let mut out: Vec<BoundMarket> = vec![];
    for p in positions {
        if !crate::perp_markets::is_market_position(p) {
            continue;
        }
        let (Some(package_id), Some(asset)) = (
            p.source.strip_prefix("package:"),
            p.vars.get("asset").and_then(|a| a.parse::<u32>().ok()),
        ) else {
            continue;
        };
        let word = alloy::primitives::U256::from(asset).to_be_bytes::<32>();
        let mut at = lib
            .iter()
            .filter(|a| a.instruction.position_id.to_string() == p.position_id)
            .peekable();
        if at.peek().is_none() {
            continue;
        }
        let committed = at.all(|a| {
            a.protocol == "hyperliquid"
                && a.instruction
                    .state
                    .iter()
                    .any(|w| w.as_ref() == word.as_slice())
        });
        if committed && !out.iter().any(|b| b.position_id == p.position_id) {
            out.push(BoundMarket {
                package_id: package_id.to_owned(),
                position_id: p.position_id.clone(),
                asset,
            });
        }
    }
    out
}

/// What protection may be placed on, from [`trusted_declaration`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Coverage {
    /// Every covered market (sorted, once each).
    pub assets: Vec<u32>,
    /// The covered package's own listed markets (sorted, once each).
    pub listed: Vec<u32>,
}

/// The protective-orders declaration Orbit may act on, from installed packages that are both
/// from a curator whose key matches an effective pin (`[packages.trusted_curators]`, else the
/// shipped pin) and whose perp markets are in this Safe's composed instruction root. Anything
/// else is treated exactly as absent. "Root" is the root Orbit has loaded for the Safe, which
/// `finalize_root_update` replaces; trading checks it against the chain separately. Covered
/// markets are the package's prototypes that are in the root plus the markets the root binds
/// under that package's perp instruction (`bound`, from [`bound_markets`]). A market not in the
/// root stays uncovered.
pub(crate) fn trusted_declaration<'a>(
    installed: impl IntoIterator<Item = &'a crate::packages::PackageManifest>,
    trusted_curators: &std::collections::BTreeMap<String, Address>,
    root_position_ids: &[String],
    bound: &[BoundMarket],
) -> (Result<Option<ProtectiveOrders>, &'static str>, Coverage) {
    // The catalog's own pin rule, not a copy of it.
    let pinned = |m: &crate::packages::PackageManifest| {
        crate::packages::catalog::is_pinned(trusted_curators, m)
    };
    let in_root = |m: &crate::packages::PackageManifest| -> Vec<u32> {
        let mut assets: Vec<u32> = m
            .chain_section(999)
            .map(|s| {
                s.positions
                    .iter()
                    .filter(|p| {
                        p.instruction_key == "hyperliquid-perp"
                            && root_position_ids.contains(&p.position_id)
                    })
                    .filter_map(|p| p.vars.get("asset")?.as_str()?.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        assets.extend(
            bound
                .iter()
                .filter(|b| {
                    b.package_id == m.package_id && root_position_ids.contains(&b.position_id)
                })
                .map(|b| b.asset),
        );
        assets.sort_unstable();
        assets.dedup();
        assets
    };
    let trusted: Vec<(&crate::packages::PackageManifest, Vec<u32>)> = installed
        .into_iter()
        .filter(|m| {
            m.chain_section(999)
                .is_some_and(|s| s.protective_orders.is_some())
        })
        .filter(|m| pinned(m))
        .map(|m| (m, in_root(m)))
        .filter(|(_, assets)| !assets.is_empty())
        .collect();
    let declared =
        crate::packages::declared_protective_orders(trusted.iter().map(|(m, _)| *m), 999);
    let mut listed: Vec<u32> = trusted
        .iter()
        .flat_map(|(m, _)| crate::packages::protective_markets(m, 999))
        .collect();
    listed.sort_unstable();
    listed.dedup();
    let mut assets: Vec<u32> = trusted.into_iter().flat_map(|(_, a)| a).collect();
    assets.sort_unstable();
    assets.dedup();
    (declared, Coverage { assets, listed })
}

// ── wire parsing ────────────────────────────────────────────────────────────

/// The most rows Orbit reads from one open-orders answer.
const MAX_BOOK_ROWS: usize = 512;

/// `frontendOpenOrders`, bounded and exact. A malformed row refuses the whole read, and so does
/// a book larger than Orbit reads: a cancel or a read-back must never be decided from a
/// half-understood book.
pub(crate) fn parse_open_orders(body: &Value) -> Result<Vec<OpenRow>, &'static str> {
    let rows = body.as_array().ok_or("open_orders_malformed")?;
    if rows.len() > MAX_BOOK_ROWS {
        return Err("open_orders_too_many");
    }
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let coin = row["coin"]
            .as_str()
            .filter(|c| !c.is_empty() && c.len() <= 64)
            .ok_or("open_orders_malformed")?;
        let oid = row["oid"].as_u64().ok_or("open_orders_malformed")?;
        let is_buy = match row["side"].as_str() {
            Some("B") => true,
            Some("A") => false,
            _ => return Err("open_orders_malformed"),
        };
        let order_type = row["orderType"]
            .as_str()
            .filter(|t| t.len() <= 64)
            .unwrap_or("")
            .to_owned();
        let is_trigger = row["isTrigger"] == Value::Bool(true);
        let kind = if !is_trigger {
            None
        } else if order_type.starts_with("Stop") {
            Some(ProtectiveKind::StopLoss)
        } else if order_type.starts_with("Take Profit") {
            Some(ProtectiveKind::TakeProfit)
        } else {
            None
        };
        out.push(OpenRow {
            oid,
            coin: coin.to_owned(),
            is_buy,
            kind,
            trigger_px: row["triggerPx"]
                .as_str()
                .and_then(|t| WireDecimal::parse(t).ok()),
            reduce_only: row["reduceOnly"] == Value::Bool(true),
            is_trigger,
            size: row["sz"]
                .as_str()
                .and_then(|s| WireDecimal::parse(s).ok())
                .map(|s| s.as_str().to_owned())
                .unwrap_or_default(),
            order_type,
            placed_ms: row["timestamp"].as_u64(),
            cloid: row["cloid"]
                .as_str()
                .filter(|c| c.len() == 34 && c.starts_with("0x"))
                .map(str::to_ascii_lowercase),
        });
    }
    Ok(out)
}

/// The ids of the orders resting on Hyperliquid for this Safe, on every dex these assets are
/// on. A failed read is an error, never "no orders".
pub(crate) async fn resting_order_ids(
    safe: alloy::primitives::Address,
    assets: impl IntoIterator<Item = u32>,
) -> Result<Vec<u64>, &'static str> {
    Ok(open_orders_across(&HttpVenue { safe }, assets)
        .await?
        .into_iter()
        .map(|r| r.oid)
        .collect())
}

/// The resting orders on every dex these assets are on: the default dex always, and each HIP-3
/// dex (`100000 + dex * 10000 + index`) by its `perpDexs` name. One failed read fails the whole
/// book; it is never read as "no orders".
pub(crate) async fn open_orders_across<V: Venue>(
    venue: &V,
    assets: impl IntoIterator<Item = u32>,
) -> Result<Vec<OpenRow>, &'static str> {
    let hip3: std::collections::BTreeSet<u32> = assets
        .into_iter()
        .filter_map(crate::packages::dex_of_asset)
        .filter(|d| *d != 0)
        .collect();
    let mut book = venue.open_orders("").await?;
    if hip3.is_empty() {
        return Ok(book);
    }
    let names = venue.dex_names().await?;
    for d in hip3 {
        let name = names
            .get(d as usize)
            .filter(|n| !n.is_empty())
            .ok_or("open_orders_unreadable")?;
        book.extend(venue.open_orders(name).await?);
    }
    Ok(book)
}

/// The perp dex a market's coin names: `xyz` for `xyz:NVDA`, the default dex (`""`) for a plain
/// coin. Pure.
pub(crate) fn dex_of_coin(coin: &str) -> &str {
    coin.split_once(':').map_or("", |(dex, _)| dex)
}

/// `metaAndAssetCtxs` → one market's index, size decimals and mark.
pub(crate) fn parse_market(body: &Value, coin: &str) -> Result<Option<MarketFacts>, &'static str> {
    let universe = body[0]["universe"].as_array().ok_or("meta_malformed")?;
    let ctxs = body[1].as_array().ok_or("meta_malformed")?;
    let mut found = None;
    for (index, m) in universe.iter().enumerate().take(4096) {
        if m["name"].as_str() != Some(coin) {
            continue;
        }
        if found.is_some() {
            // Two markets with one name: never guess.
            return Err("meta_malformed");
        }
        let sz_decimals = m["szDecimals"]
            .as_u64()
            .filter(|d| *d <= 6)
            .ok_or("meta_malformed")? as u32;
        let mark = ctxs
            .get(index)
            .and_then(|c| c["markPx"].as_str())
            .and_then(|p| WireDecimal::parse(p).ok())
            .ok_or("mark_unavailable")?;
        found = Some(MarketFacts {
            coin: coin.to_owned(),
            asset: u32::try_from(index).map_err(|_| "meta_malformed")?,
            sz_decimals,
            mark,
        });
    }
    Ok(found)
}

fn exact_signed_decimal(size: &str) -> Option<bool> {
    let magnitude = size.strip_prefix('-').unwrap_or(size);
    let (whole, fraction) = magnitude.split_once('.').unwrap_or((magnitude, ""));
    let exact = !whole.is_empty()
        && whole.len() <= 20
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.len() <= 8
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && !(magnitude.contains('.') && fraction.is_empty());
    exact.then(|| whole.bytes().chain(fraction.bytes()).all(|b| b == b'0'))
}

/// One coin's signed size from `clearinghouseState`, read strictly and on its own (not through
/// the display reader, which drops rows it cannot read). The read is unknown (`Err`), never
/// flat, when: `assetPositions` is missing or not a list; any row is not `oneWay` or not a
/// `{position: {coin, szi}}`; any `szi` is not an exact decimal; or a coin appears twice. Zero
/// is flat.
pub(crate) fn parse_position(body: &Value, coin: &str) -> Result<Option<String>, &'static str> {
    let rows = body["assetPositions"]
        .as_array()
        .ok_or("position_unreadable")?;
    if rows.len() > MAX_BOOK_ROWS {
        return Err("position_unreadable");
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut found = None;
    for row in rows {
        if row["type"].as_str() != Some("oneWay") {
            return Err("position_unreadable");
        }
        let (Some(c), Some(szi)) = (
            row["position"]["coin"].as_str(),
            row["position"]["szi"].as_str(),
        ) else {
            return Err("position_unreadable");
        };
        if !seen.insert(c.to_owned()) {
            return Err("position_unreadable");
        }
        let zero = exact_signed_decimal(szi).ok_or("position_unreadable")?;
        if c == coin && !zero {
            found = Some(szi.to_owned());
        }
    }
    Ok(found)
}

// ── production transport ────────────────────────────────────────────────────

pub(crate) struct HttpVenue {
    pub safe: Address,
}

pub(crate) async fn info_post(body: Value) -> Result<Value, &'static str> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "source_unavailable")?;
    let mut response = http
        .post(crate::reads::hypercore::info_url())
        .json(&body)
        .send()
        .await
        .map_err(|_| "source_unavailable")?;
    if response.status().as_u16() == 429 {
        return Err("busy");
    }
    if !response.status().is_success() {
        return Err("source_unavailable");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "source_unavailable")? {
        if bytes.len() + chunk.len() > 512 * 1024 {
            return Err("source_too_large");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "source_malformed")
}

impl Venue for HttpVenue {
    async fn agents(&self) -> Result<Vec<ExtraAgent>, &'static str> {
        crate::reads::hypercore::extra_agents(self.safe)
            .await
            .map(|(a, _)| a)
    }
    async fn position(&self, coin: &str) -> Result<Option<String>, &'static str> {
        // A HIP-3 market (`dex:COIN`) is margined on its own dex: read that dex's positions.
        let body = info_post(json!({"type": "clearinghouseState", "user": format!("{:#x}", self.safe), "dex": dex_of_coin(coin)}))
            .await?;
        parse_position(&body, coin)
    }
    async fn market(&self, coin: &str) -> Result<Option<MarketFacts>, &'static str> {
        let dex = dex_of_coin(coin);
        let mut facts = parse_market(
            &info_post(json!({"type": "metaAndAssetCtxs", "dex": dex})).await?,
            coin,
        )?;
        // A HIP-3 market's asset id is `100000 + dex index * 10000 + index`; the dex index is
        // its place in `perpDexs`.
        if !dex.is_empty()
            && let Some(f) = facts.as_mut()
        {
            let dexs = info_post(json!({"type": "perpDexs"})).await?;
            let index = dexs
                .as_array()
                .and_then(|rows| rows.iter().position(|r| r["name"].as_str() == Some(dex)))
                .and_then(|i| u32::try_from(i).ok())
                .filter(|i| *i > 0)
                .ok_or("meta_malformed")?;
            f.asset = crate::packages::dex_asset_range(index)
                .and_then(|r| u32::try_from(r.start + u64::from(f.asset)).ok())
                .ok_or("meta_malformed")?;
        }
        Ok(facts)
    }
    async fn open_orders(&self, dex: &str) -> Result<Vec<OpenRow>, &'static str> {
        parse_open_orders(
            &info_post(json!({"type": "frontendOpenOrders", "user": format!("{:#x}", self.safe), "dex": dex}))
                .await?,
        )
    }
    async fn dex_names(&self) -> Result<Vec<String>, &'static str> {
        let rows = info_post(json!({"type": "perpDexs"})).await?;
        let rows = rows.as_array().ok_or("meta_malformed")?;
        Ok(rows
            .iter()
            .map(|r| r["name"].as_str().unwrap_or_default().to_owned())
            .collect())
    }
    async fn submit(&self, body: &Value) -> Result<ExchangeOutcome, String> {
        hl::submit(body).await
    }
    async fn settle(&self) {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    }
}

// ── the tools ───────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtectPositionArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // These docs ship in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// The perp market, for example `HYPE`.
    pub market: String,
    /// Close the whole position if the price reaches this level against you.
    #[serde(default)]
    pub stop_loss_price: Option<String>,
    /// Close the whole position if the price reaches this level in your favour.
    #[serde(default)]
    pub take_profit_price: Option<String>,
    /// Optional, for the stop-loss only: how far past its trigger price the
    /// stop-loss may sell at market, in basis points of the trigger price
    /// (100 = 1%). Omit it to use the owner's setting, then the package's
    /// suggestion (or its default for markets it doesn't list); with none of
    /// them the stop-loss is a limit at its trigger price.
    #[serde(default)]
    pub stop_market_slippage_bps: Option<u32>,
    /// Omit to see what would be placed. To place it, pass the
    /// `preview_id` that preview returned, with the same other arguments.
    #[serde(default)]
    pub preview_id: Option<String>,
}

/// #177: the owner's stop-loss allowance for one Safe.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetStopLossSlippageArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // These docs ship in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// The owner's allowance: how far past its trigger price a stop-loss may
    /// sell at market, in basis points of the trigger price (100 = 1%).
    #[serde(default)]
    pub stop_market_slippage_bps: Option<u32>,
    /// `true` removes the owner's setting (the package's suggestion, if any,
    /// applies again).
    #[serde(default)]
    pub clear: bool,
}

/// #177: read the stop-loss allowance in use for one Safe.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetStopLossSlippageArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // These docs ship in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
}

/// Where the owner's stop-loss allowance for a Safe is kept.
fn owner_slippage_path(state: &std::path::Path, safe: Address) -> std::path::PathBuf {
    state
        .join("hyperliquid")
        .join(format!("stop-loss-slippage-{safe:x}.json"))
}

/// The owner's stop-loss allowance for a Safe, `None` when unset. An unreadable file is an
/// error, never "unset": the owner's choice must not silently give way to the package's.
pub(crate) fn owner_stop_slippage(
    state: &std::path::Path,
    safe: Address,
) -> Result<Option<u32>, String> {
    let unreadable = || {
        "Orbit couldn't read your stop-loss setting for this Safe, so it placed nothing. Set it again with set_stop_loss_slippage.".to_string()
    };
    match std::fs::read(owner_slippage_path(state, safe)) {
        Ok(bytes) => {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
            let bps = v["stop_market_slippage_bps"]
                .as_u64()
                .and_then(|b| u32::try_from(b).ok())
                .ok_or_else(unreadable)?;
            readable_slippage(bps).map(Some).map_err(|_| unreadable())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(unreadable()),
    }
}

/// Saves (`Some`) or removes (`None`) the owner's stop-loss allowance.
pub(crate) fn save_owner_stop_slippage(
    state: &std::path::Path,
    safe: Address,
    bps: Option<u32>,
) -> Result<(), String> {
    let path = owner_slippage_path(state, safe);
    match bps {
        None => match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        },
        Some(bps) => {
            readable_slippage(bps)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            let body = json!({
                "stop_market_slippage_bps": bps,
                "set_at": chrono::Utc::now().timestamp(),
            });
            crate::perms::write_private(&path, body.to_string().as_bytes())
                .map_err(|e| e.to_string())
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelProtectionArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // These docs ship in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    pub market: String,
    /// `stop_loss`, `take_profit` or `both`.
    pub which: Which,
    /// Omit to see what would be cancelled; pass the preview's `preview_id`
    /// to cancel exactly that.
    #[serde(default)]
    pub preview_id: Option<String>,
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

fn output(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        serde_json::to_string_pretty(&value).map_err(err)?,
    )]))
}

fn refusal_json(r: &Refusal) -> Value {
    json!({
        "ready": false,
        "state": r.state,
        "in_words": r.sentence,
        "next": r.next.clone().unwrap_or_else(|| "nothing to do here until that changes".into()),
    })
}

/// Everything the tools resolve locally before talking to Hyperliquid.
pub(crate) struct Local {
    pub machine: String,
    pub cfg: crate::settings::MachineConfig,
    pub operator: Address,
    pub signer: std::sync::Arc<dyn alloy::signers::Signer + Send + Sync>,
}

impl Service {
    /// The Safe, its chain, the operator and the key that must be that
    /// operator. Mirrors `apply_hyperliquid_account_change`.
    pub(crate) async fn protective_local(
        &self,
        safe: &str,
        expected_safe: Address,
        expected_chain_id: u64,
    ) -> Result<Result<Local, Refusal>, McpError> {
        let cfg = self.machine_cfg(safe)?;
        if cfg.safe != expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(expected_chain_id)
        {
            return Err(err(
                "The Safe address or chain differs from the configured Safe. Reopen the exact Safe.",
            ));
        }
        if expected_chain_id != 999 {
            return Ok(Err(refuse(
                "wrong_chain",
                format!(
                    "Stop-loss and take-profit apply to Hyperliquid positions of a HyperEVM Safe; this Safe is on {}.",
                    crate::kit_chain::display_name(&cfg.chain)
                ),
            )));
        }
        // An executed signer removal stops Orbit here too.
        self.settle_signer_route(safe, &cfg).await;
        // DIA-3417: Orbit's separate Hyperliquid key, or the operator where it alone is registered
        // (before 0.1.16). Only the list says which one acts: without it Orbit would guess, and a
        // wrong guess reads as "not registered".
        let Ok((listed, _)) = crate::reads::hypercore::extra_agents(cfg.safe).await else {
            return Ok(Err(busy()));
        };
        let _ = crate::owner::hyperliquid_signer::observe_agents(
            &self.settings().state_dir(),
            safe,
            cfg.safe,
            &listed,
            crate::reads::hypercore::now(),
        );
        let Some(identity) = self.hl_identity(&cfg, Some(&listed)) else {
            return Ok(Err(refuse(
                "signer_not_registered",
                "Orbit has no Hyperliquid key or operator wallet set up here, so it has nothing registered with Hyperliquid. Nothing was placed.",
            )));
        };
        let operator = identity.address;
        let signer = match self.hl_signer(cfg.safe, identity).await {
            Ok(signer) => signer,
            Err(why) => return Ok(Err(refuse("signer_not_registered", why))),
        };
        let machine = self
            .settings()
            .machines
            .iter()
            .find(|(_, c)| c.safe == cfg.safe && crate::chain::chain_id_for(&c.chain) == Some(999))
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| safe.to_owned());
        Ok(Ok(Local {
            machine,
            cfg,
            operator,
            signer: signer.into(),
        }))
    }

    /// Stop switch, then (for cancelling) pause, then (for placing) the mandate. Read fresh on
    /// every call of the closure. `placing` is true for a place: everything this path places is a
    /// reduce-only stop-loss or take-profit (layers 1-3), a conditional close, so the pause doesn't
    /// hold it back, the same as a close. The owner's stop switch and the check for orders Orbit
    /// didn't send always do. A cancel takes protection away, so the pause still holds it.
    pub(crate) fn protective_gate(
        &self,
        machine: &str,
        safe: Address,
        placing: bool,
    ) -> Result<(), Refusal> {
        if crate::hl_monitor::key_stopped(&self.settings().state_dir(), safe) {
            return Err(Refusal {
                state: "stopped",
                sentence: "Orbit has stopped using its Hyperliquid key for this Safe, so it placed nothing. Orders already resting stay as they are.".into(),
                next: Some(crate::hl_agent::RESUME_NEXT.into()),
            });
        }
        let ctx = self.pipeline();
        let paused = !placing
            && ctx
                .indexer
                .lock()
                .map_err(|_| busy())?
                .execution_paused(ctx.settings.mcp.execution_paused)
                .unwrap_or(true);
        if paused {
            return Err(Refusal {
                state: "paused",
                sentence: "Execution is paused, so Orbit isn't cancelling orders. Orders already resting stay as they are.".into(),
                next: Some("set_execution_paused { paused: false } resumes it.".into()),
            });
        }
        if placing {
            let mode = crate::pipeline::operating_mode_for(&ctx, machine);
            if crate::pipeline::governing_mandate(&ctx, machine, &mode).is_none() {
                return Err(refuse(
                    "no_mandate",
                    "There is no active mandate signed for this Safe, so Orbit won't place orders for it. Nothing was placed.",
                ));
            }
        }
        Ok(())
    }

    /// [`Self::protective_gate`] for the agent's own cancelling, with the network's `pause` as read for
    /// this call. Of two pauses, the network's is named: resuming Orbit's own wouldn't do. One that
    /// can't be read holds nothing back.
    fn cancel_gate(&self, machine: &str, safe: Address, pause: Pause) -> Result<(), Refusal> {
        let gate = self.protective_gate(machine, safe, false);
        let another = matches!(&gate, Err(r) if r.state != "paused");
        if pause != Pause::OnNetwork || another {
            return gate;
        }
        Err(refuse(
            "paused_on_network",
            "Nothing was cancelled: your agent's access to your wallet is paused on the network. Your orders stay as they are.",
        ))
    }

    /// The composed positions of the document that produced exactly the root `lib` holds; empty
    /// when there is none.
    pub(crate) fn composed_positions_for_root(
        &self,
        machine: &str,
        lib: &crate::instructions::InstructionLibrary,
    ) -> Vec<crate::compose::CaliberPosition> {
        let root = lib.root();
        crate::compose::load_caliber_for_root(
            &self.settings().state_dir(),
            machine,
            &format!("{root:?}"),
        )
        .filter(|c| {
            !root.is_zero() && c.produced_root.parse::<alloy::primitives::B256>().ok() == Some(root)
        })
        .map(|c| c.doc.positions)
        .unwrap_or_default()
    }

    /// Only a pinned curator's package whose perp markets are in this Safe's composed root counts;
    /// see [`trusted_declaration`].
    pub(crate) fn protective_declared(
        &self,
        machine: &str,
    ) -> (Result<Option<ProtectiveOrders>, &'static str>, Coverage) {
        let Ok(installed) = self.inner.packages.list(machine) else {
            return (Err("packages_unreadable"), Coverage::default());
        };
        // No composed root: nothing is governed, so nothing is trusted.
        // Every instruction kind counts: a perps root holds no accounting instruction, so the valued
        // positions alone are empty.
        let (root_ids, bound) = {
            let libs = self.libraries();
            match libs.get(machine) {
                Some(lib) => {
                    // The markets bound in this root, from the composition that produced exactly this root.
                    let bound = bound_markets(lib, &self.composed_positions_for_root(machine, lib));
                    (lib.rooted_position_ids(), bound)
                }
                None => (vec![], vec![]),
            }
        };
        trusted_declaration(
            installed.iter().map(|p| &p.manifest),
            &self.settings().packages.trusted_curators,
            &root_ids,
            &bound,
        )
    }

    /// Where Orbit records which previews were used for a Safe.
    fn spent_previews(&self, safe: Address) -> std::path::PathBuf {
        self.settings()
            .state_dir()
            .join("hyperliquid")
            .join(format!("spent-previews-{safe:x}.json"))
    }

    /// Where Orbit records the protective orders it placed for a Safe.
    pub(crate) fn placed_registry(&self, safe: Address) -> std::path::PathBuf {
        crate::hl_monitor::protective_registry(&self.settings().state_dir(), safe)
    }

    /// Settles earlier "didn't check" after-action rows for `machine`
    /// ([`crate::reliability::settle_unchecked_sweeps`]). Housekeeping on rows that only said Orbit
    /// didn't check, never a stand-in for a check.
    fn settle_unchecked_sweeps(&self, machine: &str) {
        let guard = match self.inner.indexer.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        crate::reliability::settle_unchecked_sweeps(&guard, machine);
    }

    pub(crate) fn record_protective(
        &self,
        machine: &str,
        chain: &str,
        id: String,
        state: &str,
        label: &str,
        detail: Value,
    ) {
        let now = chrono::Utc::now().timestamp();
        let (status, reason_code) = recorded_status(state);
        let row = crate::indexer::store::OperationRow {
            id,
            machine: machine.to_owned(),
            kind: "hyperliquid_protective_order".into(),
            status: status.into(),
            reason_code: reason_code.map(str::to_owned),
            reason: Some(label.to_owned()),
            remediation: None,
            tx_hash: None,
            created_unix: now,
            updated_unix: now,
            detail_json: json!({
                "label": label,
                "detail": detail,
                "activity": {"category": "operations", "kind": "hyperliquid_protective_order", "label": label, "chain": chain, "detail": label, "transaction_url": Value::Null, "source": "operation"},
            })
            .to_string(),
        };
        // A poisoned lock must not panic after a send has happened. The store is the database, not the
        // guard's data.
        let guard = match self.inner.indexer.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let _ = guard.record_operation(&row);
    }
}

impl Service {
    /// The configured Safe, checked against the identity the caller read, for the stop-loss
    /// allowance tools.
    fn slippage_safe(
        &self,
        safe: &str,
        expected_safe: Address,
        expected_chain_id: u64,
    ) -> Result<crate::settings::MachineConfig, McpError> {
        let cfg = self.machine_cfg(safe)?;
        if cfg.safe != expected_safe
            || crate::chain::chain_id_for(&cfg.chain) != Some(expected_chain_id)
        {
            return Err(err(
                "The Safe address or chain differs from the configured Safe. Reopen the exact Safe.",
            ));
        }
        if expected_chain_id != 999 {
            return Err(err(format!(
                "Stop-loss orders apply to Hyperliquid positions of a HyperEVM Safe; this Safe is on {}.",
                crate::kit_chain::display_name(&cfg.chain)
            )));
        }
        Ok(cfg)
    }

    /// The allowance a stop-loss on this Safe would use now (no per-order value), with its source
    /// and the plain line.
    fn stop_slippage_now(&self, safe: &str, cfg: &crate::settings::MachineConfig) -> Value {
        let owner = owner_stop_slippage(&self.settings().state_dir(), cfg.safe);
        let (package, unlisted) = match self.protective_declared(safe).0 {
            Ok(Some(d)) => (d.market_slippage_bps, d.unlisted_market_slippage_bps),
            _ => (None, None),
        };
        let owner_bps = owner.as_ref().ok().copied().flatten();
        let in_use = stop_slippage(None, owner_bps, package, None);
        // A market the root binds but the package doesn't list.
        let unlisted_in_use = stop_slippage(None, owner_bps, None, unlisted);
        let mut in_words = stop_slippage_words(in_use);
        if unlisted_in_use != in_use {
            in_words.push(' ');
            in_words.push_str(&unlisted_slippage_words(unlisted_in_use));
        }
        let mut v = json!({
            "in_use_bps": in_use.map(|s| s.bps),
            "source": in_use.map(|s| s.source),
            "owner_bps": owner_bps,
            "package_bps": package,
            "unlisted_in_use_bps": unlisted_in_use.map(|s| s.bps),
            "unlisted_source": unlisted_in_use.map(|s| s.source),
            "package_unlisted_bps": unlisted,
            "in_words": in_words,
        });
        if let Err(why) = owner {
            v["in_words"] = json!(why);
            v["owner_setting_unreadable"] = json!(true);
        }
        v
    }
}

#[tool_router(router = protective_orders_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. For a HyperEVM Safe: how a stop-loss placed by protect_position exits now. in_words is one plain line for the owner: either it sells at market at most N% past its trigger price, naming where that allowance comes from (your setting, or the package's suggestion), or it is a limit at its trigger price because neither is set. When markets the Safe can trade but the package doesn't list exit differently (the package's default for markets it doesn't list), in_words adds a second sentence and unlisted_in_use_bps / unlisted_source give that allowance. in_use_bps is in basis points of the trigger price (100 = 1%). A per-order stop_market_slippage_bps on protect_position comes before both. Pass safe, expected_safe, expected_chain_id."
    )]
    pub(crate) async fn get_stop_loss_slippage(
        &self,
        Parameters(args): Parameters<GetStopLossSlippageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.slippage_safe(&args.safe, args.expected_safe, args.expected_chain_id)?;
        let mut v = self.stop_slippage_now(&args.safe, &cfg);
        v["safe"] = json!(args.safe);
        output(v)
    }

    #[tool(
        description = "OWNER STEP FROM CHAT (plain, on the owner's word). Set the owner's allowance for stop-loss orders on a HyperEVM Safe: how far past its trigger price a stop-loss may sell at market, in basis points of the trigger price (stop_market_slippage_bps, 1 to 9999; 100 = 1%). Only the number the owner names; never choose one. clear:true removes it. It comes before the package's suggested market_slippage_bps and its default for markets it doesn't list; an agent's per-order stop_market_slippage_bps on protect_position comes before it. Orders already resting don't change. Show the answer's in_words to the owner. Pass safe, expected_safe, expected_chain_id, and stop_market_slippage_bps or clear."
    )]
    pub(crate) async fn set_stop_loss_slippage(
        &self,
        Parameters(args): Parameters<SetStopLossSlippageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.slippage_safe(&args.safe, args.expected_safe, args.expected_chain_id)?;
        let state = self.settings().state_dir();
        let new = match (args.stop_market_slippage_bps, args.clear) {
            (Some(_), true) => {
                return Err(err(
                    "Pass either stop_market_slippage_bps or clear, not both. Nothing was changed.",
                ));
            }
            (None, false) => {
                return Err(err(
                    "Pass the owner's stop_market_slippage_bps, or clear:true to remove it. Nothing was changed.",
                ));
            }
            (Some(bps), false) => Some(readable_slippage(bps).map_err(err)?),
            (None, true) => None,
        };
        let before = owner_stop_slippage(&state, cfg.safe).ok().flatten();
        save_owner_stop_slippage(&state, cfg.safe, new).map_err(err)?;
        // The agent can already pass its own value per order, so this setting guards nothing against
        // the agent; it runs on the owner's word as the agent relays it, audited as such.
        self.pipeline().audit.record(
            "set_stop_loss_slippage",
            &args.safe,
            "n/a",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &json!({"by": "agent_on_owner_word", "surface": "mcp",
                "before_bps": before, "after_bps": new})
            .to_string(),
            None,
            None,
            None,
            None,
        );
        let mut v = self.stop_slippage_now(&args.safe, &cfg);
        v["safe"] = json!(args.safe);
        v["changed"] = json!(before != new);
        output(v)
    }

    #[tool(
        description = "WRITE. Protect an open Hyperliquid perp position of a HyperEVM Safe with a stop-loss and/or take-profit, placed by ORBIT's registered Hyperliquid signer (no wallet, no extra click). The orders are reduce-only: they can only close the position, never open or add to one. Side and size always come from the position as Hyperliquid reports it now, so the request names only the market and the prices. Any perp market the Safe's permissions let it trade can be protected. Call first without `preview_id` and show the user `in_words` verbatim; then call again with the same arguments and the returned `preview_id` to place exactly that. If anything changed in between, nothing is placed and you preview again. A trigger the price has already passed is refused (use close instead). A new stop-loss or take-profit replaces the old one on that market once the new one is confirmed on the exchange. While your agent is paused, or if Orbit can't read whether it is, the old one stays as well. Needs Hyperliquid package 0.1.6 or later. Pass safe, expected_safe, expected_chain_id, market, and stop_loss_price and/or take_profit_price. Optional stop_market_slippage_bps (stop-loss only): how far past its trigger price the stop-loss may sell at market, in basis points of the trigger price (100 = 1%); omitted, the owner's setting (set_stop_loss_slippage) applies, then the package's suggested market_slippage_bps (for a market the package lists) or its default for markets it doesn't list (for any other market the Safe's permissions let it trade); with none of them the stop-loss is a limit at its trigger price and may not fill in a fast move. A take-profit is always a limit at its price. Orbit picks no allowance itself."
    )]
    pub(crate) async fn protect_position(
        &self,
        Parameters(args): Parameters<ProtectPositionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let local = match self
            .protective_local(&args.safe, args.expected_safe, args.expected_chain_id)
            .await?
        {
            Ok(l) => l,
            Err(r) => return output(refusal_json(&r)),
        };
        let (declared, coverage) = self.protective_declared(&local.machine);
        let owner_stop_slippage_bps =
            match owner_stop_slippage(&self.settings().state_dir(), local.cfg.safe) {
                Ok(v) => v,
                Err(why) => return output(refusal_json(&refuse("setting_unreadable", why))),
            };
        let gate_fn = || self.protective_gate(&local.machine, local.cfg.safe, true);
        let ctx = self.pipeline();
        let now_fn = crate::reads::hypercore::now;
        let auth = Authority {
            account: local.cfg.safe,
            chain_id: 999,
            declared,
            covered_assets: coverage.assets,
            listed_assets: coverage.listed,
            operator: local.operator,
            gates: &gate_fn,
            now: &now_fn,
            owner_stop_slippage_bps,
            pause: Asks::Wallet(&ctx, &local.cfg),
        };
        let req = Request {
            market: args.market.clone(),
            stop_loss: args.stop_loss_price.clone(),
            take_profit: args.take_profit_price.clone(),
            stop_market_slippage_bps: args.stop_market_slippage_bps,
        };
        let venue = HttpVenue {
            safe: local.cfg.safe,
        };
        let Some(expected_id) = args.preview_id.as_deref() else {
            return output(match preview(&venue, &auth, &req).await {
                Ok(p) => json!({
                    "ready": true,
                    "state": "preview",
                    "in_words": p.in_words,
                    "market": format!("{}-PERP", p.coin),
                    "preview_id": p.id,
                    "signed_by": "Orbit's registered Hyperliquid signer",
                    "next": "show in_words to the user verbatim; if they agree, call protect_position again with the same arguments and this preview_id",
                }),
                Err(r) => {
                    self.signer_refusal_json(&local.machine, &local.cfg, refusal_json(&r))
                        .await
                }
            });
        };
        // The token the market settles profit and loss in, for the fill sentence: read before the
        // send, never between a send and its record (absent when the read fails).
        let quote = match coin_of(&req.market) {
            Some(coin) => crate::writes::in_words::quote_for_coin(&coin).await,
            None => None,
        };
        // DIA-3417: from the send until the order ids are recorded, the monitor doesn't judge.
        let _placing = crate::hl_monitor::placing();
        let nonces =
            crate::hl_agent::Nonces::for_agent(&self.settings().state_dir(), local.operator);
        let spent = SpentPreviews::at(self.spent_previews(local.cfg.safe));
        let out = match place(
            &venue,
            &auth,
            &req,
            expected_id,
            &spent,
            local.signer.as_ref(),
            &nonces,
        )
        .await
        {
            Ok(o) => o,
            Err(r) => {
                return output(
                    self.signer_refusal_json(&local.machine, &local.cfg, refusal_json(&r))
                        .await,
                );
            }
        };
        // Remember what Orbit placed, so the close cleanup cancels only its own orders. A failed write
        // leaves them for the owner, never cancels more.
        let placed: Vec<u64> = out
            .legs
            .iter()
            .filter(|l| l.state == "placed")
            .filter_map(|l| l.oid)
            .collect();
        let registry_ok = placed.is_empty()
            || registry_add(
                &self.placed_registry(local.cfg.safe),
                out.preview.asset,
                &placed,
                crate::reads::hypercore::now(),
            )
            .is_ok();
        // One ledger row per leg, each with its own status.
        for leg in &out.legs {
            let state = if out.state == "busy" || out.state == "rejected" {
                out.state
            } else {
                leg.state
            };
            self.record_protective(
                &local.machine,
                &local.cfg.chain,
                format!("hl-protect-{}-{}-{}", out.nonce_ms, out.preview.asset, leg.kind.wire()),
                state,
                &out.preview.in_words,
                json!({"market": format!("{}-PERP", out.preview.coin), "kind": leg.kind.wire(), "trigger": leg.trigger, "oid": leg.oid, "reason": leg.reason.as_ref().or(out.reason.as_ref()), "replaced": out.replaced, "replace_left": out.replace_left, "response": out.response, "connection_id": format!("{:#x}", out.connection_id), "quote": quote}),
            );
        }
        output(json!({
            "ready": out.state == "placed",
            "state": out.state,
            "in_words": place_words(&out),
            "market": format!("{}-PERP", out.preview.coin),
            "legs": out.legs.iter().map(|l| json!({"kind": l.kind.wire(), "trigger": l.trigger, "state": l.state, "oid": l.oid, "reason": l.reason})).collect::<Vec<_>>(),
            "replaced": out.replaced,
            "replace_left": out.replace_left,
            "next": match out.state {
                "placed" => "nothing more; the orders show with your open orders",
                "partly_placed" => "do NOT place the pair again: the order in place stays; ask the user before placing only the missing one",
                "unconfirmed" => "do NOT place it again yet: check the open orders first",
                _ => "nothing was placed; you can ask again",
            },
            "technical": {"oids": out.oids(), "nonce": out.nonce_ms, "connection_id": format!("{:#x}", out.connection_id), "signed_by": "kit_operator", "placement_recorded": registry_ok},
        }))
    }

    #[tool(
        description = "WRITE. Cancel the stop-loss and/or take-profit on one Hyperliquid perp market of a HyperEVM Safe, using ORBIT's registered Hyperliquid signer. Only reduce-only stop-loss or take-profit orders Hyperliquid lists on that market right now are cancelled; when which covers stop_loss, so is any stop-loss given with an order on that market that Orbit hasn't placed yet (it ends, and Orbit won't place it; this part works even before Orbit's own key is on Hyperliquid). Nothing else is touched, and the position stays open. Call first without `preview_id` and show `in_words`; then call again with the same arguments and the returned `preview_id` to cancel exactly those orders. Pass safe, expected_safe, expected_chain_id, market and which (stop_loss, take_profit or both)."
    )]
    pub(crate) async fn cancel_protection(
        &self,
        Parameters(args): Parameters<CancelProtectionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let local = self
            .protective_local(&args.safe, args.expected_safe, args.expected_chain_id)
            .await?;
        // A stop-loss given with an order that Orbit hasn't placed yet is ended here too (#390), by
        // the same preview and confirm and under the same stop switch and pause. It needs no
        // Hyperliquid call, so a wallet without Orbit's key on Hyperliquid can end it as well.
        let (machine, _) = self.resolve_machine(Some(args.safe.clone()))?;
        let cfg = self.machine_cfg(&machine)?;
        let state_dir = self.settings().state_dir();
        // Read for the preview, and again for the yes.
        let pause = hl_pause::on_the_network(&self.pipeline(), &cfg).await;
        let waiting = match coin_of(&args.market) {
            Some(coin) if args.which.covers(Some(ProtectiveKind::StopLoss)) => {
                super::perp_stops::waiting_on_market(&state_dir, cfg.safe, &coin)
            }
            _ => vec![],
        };
        let local = match local {
            Ok(l) => Some(l),
            // Only the missing key may give way, and only to waiting stops: a wrong chain never
            // does. Whether it does is decided in one place (`waiting_end_rule`).
            Err(r) if super::perp_stops::refusal_gives_way(r.state, !waiting.is_empty()) => None,
            Err(r) => return output(refusal_json(&r)),
        };
        let machine = local.as_ref().map_or(machine, |l| l.machine.clone());
        let gate_fn = || self.cancel_gate(&machine, cfg.safe, pause);
        let now_fn = crate::reads::hypercore::now;
        let auth = Authority {
            account: cfg.safe,
            chain_id: 999,
            declared: Ok(None),
            covered_assets: vec![],
            listed_assets: vec![],
            operator: local.as_ref().map_or(Address::ZERO, |l| l.operator),
            gates: &gate_fn,
            now: &now_fn,
            owner_stop_slippage_bps: None,
            pause: Asks::Nobody,
        };
        let venue = HttpVenue { safe: cfg.safe };
        let coin = coin_of(&args.market).unwrap_or_default();
        let waiting_part = (!waiting.is_empty())
            .then(|| super::perp_stops::waiting_cancel_hash(cfg.safe, &coin, &waiting));
        let waiting_words = super::perp_stops::waiting_cancel_words(&waiting, &coin);
        // The owner's switches, for both parts. With a waiting stop in the call, the refusal is the
        // waiting stop's own (`waiting_end_rule`), which says what happens to it.
        let gate = || -> Result<(), Refusal> {
            match (auth.gates)() {
                Ok(()) => Ok(()),
                Err(r) if !waiting.is_empty() => {
                    let condition = match r.state {
                        "stopped" => super::perp_stops::EndCondition::KeyStopped,
                        "paused" => super::perp_stops::EndCondition::Paused,
                        _ => return Err(r),
                    };
                    super::perp_stops::waiting_end_rule(condition, &coin)?;
                    Err(r)
                }
                Err(r) => Err(r),
            }
        };
        let Some(expected_id) = args.preview_id.as_deref() else {
            if let Err(r) = gate() {
                return output(refusal_json(&r));
            }
            // The placed ones, read now (with Orbit's key); none to read without it.
            let placed = match &local {
                Some(_) => match cancel_preview(&venue, &auth, &args.market, args.which).await {
                    Ok(p) => Some(p),
                    Err(r) if waiting.is_empty() => {
                        return output(
                            self.signer_refusal_json(&machine, &cfg, refusal_json(&r))
                                .await,
                        );
                    }
                    // Orbit's key isn't on Hyperliquid: nothing of Orbit's can be on the book, and
                    // the waiting ones are ended without it.
                    Err(r) if super::perp_stops::refusal_gives_way(r.state, true) => None,
                    Err(r) => return output(refusal_json(&r)),
                },
                None => None,
            };
            let placed_rows = placed.as_ref().is_some_and(|p| !p.rows.is_empty());
            let mut in_words = match (&placed, placed_rows, waiting.is_empty()) {
                (Some(p), true, true) | (Some(p), _, true) => p.in_words.clone(),
                (Some(p), true, false) => format!("{} {waiting_words}", p.in_words),
                _ => waiting_words.clone(),
            };
            if placed.is_none()
                && let Some(left) = left_without_key(&venue, &coin, args.which).await
            {
                in_words = format!("{in_words} {left}");
            }
            let ready = placed_rows || !waiting.is_empty();
            let preview_id = match (&placed, &waiting_part) {
                (Some(p), Some(w)) => format!("{}~{w}", p.id),
                (Some(p), None) => p.id.clone(),
                (None, Some(w)) => format!("~{w}"),
                (None, None) => String::new(),
            };
            return output(json!({
                "ready": ready,
                "state": if ready { "preview" } else { "nothing_to_cancel" },
                "in_words": in_words,
                "preview_id": preview_id,
                "next": if ready { "show in_words to the user; if they agree, call cancel_protection again with the same arguments and this preview_id" } else { "nothing to do" },
            }));
        };
        // The confirm: exactly the waiting stops its preview named, and the placed ones as before.
        let (placed_id, waiting_id) = match expected_id.split_once('~') {
            Some((placed, w)) => (placed, Some(w)),
            None => (expected_id, None),
        };
        if waiting_id != waiting_part.as_deref() && waiting_id.is_some() {
            return output(refusal_json(&changed()));
        }
        let ending = if waiting_id.is_some() {
            waiting.clone()
        } else {
            vec![]
        };
        if let Err(r) = gate() {
            return output(refusal_json(&r));
        }
        let out = if placed_id.is_empty() {
            if ending.is_empty() {
                return output(refusal_json(&changed()));
            }
            if let Err(r) = SpentPreviews::at(self.spent_previews(cfg.safe))
                .claim(expected_id, crate::reads::hypercore::now())
            {
                return output(refusal_json(&r));
            }
            None
        } else {
            let Some(local) = &local else {
                return output(refusal_json(&changed()));
            };
            let nonces = crate::hl_agent::Nonces::for_agent(&state_dir, local.operator);
            let out = match cancel(
                &venue,
                &auth,
                &args.market,
                args.which,
                placed_id,
                &SpentPreviews::at(self.spent_previews(cfg.safe)),
                local.signer.as_ref(),
                &nonces,
            )
            .await
            {
                Ok(o) => o,
                Err(r) => return output(refusal_json(&r)),
            };
            if out.state != "nothing_to_cancel" {
                self.record_protective(
                    &machine,
                    &cfg.chain,
                    format!(
                        "hl-unprotect-{}-{}",
                        crate::reads::hypercore::now(),
                        out.oids.first().copied().unwrap_or(0)
                    ),
                    out.state,
                    &out.in_words,
                    json!({"market": args.market, "oids": out.oids}),
                );
            }
            Some(out)
        };
        // The waiting ones end whatever Hyperliquid said about the placed ones: nothing of them is
        // on Hyperliquid, and the person asked for both.
        let ended = match super::perp_stops::end_waiting_on_request(
            &state_dir,
            cfg.safe,
            &ending,
            crate::reads::hypercore::now(),
        ) {
            Ok(e) => e,
            Err(_) => return output(refusal_json(&busy())),
        };
        for (intent, preview) in &ended {
            let reason = super::perp_stops::ENDED_ON_REQUEST;
            self.record_protective(
                &machine,
                &cfg.chain,
                format!("hl-perp-stop-{}", intent.intent_id),
                "stop_not_placed",
                &super::perp_stops::not_placed_sentence(&preview.coin, reason),
                super::perp_stops::not_placed_detail(intent, &preview.coin, reason),
            );
        }
        let ended_ids: Vec<&str> = ended.iter().map(|(i, _)| i.intent_id.as_str()).collect();
        let ended_words = (!ended.is_empty()).then(|| waiting_words.clone());
        let Some(out) = out else {
            let left = left_without_key(&venue, &coin, args.which).await;
            let said = match ended_words {
                Some(w) => format!("Done. {w}"),
                None => {
                    "The stop-loss had already been placed or ended, so there was nothing to end."
                        .into()
                }
            };
            return output(json!({
                "ready": !ended.is_empty(),
                "state": if ended.is_empty() { "nothing_to_cancel" } else { "cancelled" },
                "in_words": match left {
                    Some(left) => format!("{said} {left}"),
                    None => said,
                },
                "technical": {"oids": [], "ended_waiting": ended_ids, "reason": null, "signed_by": null},
            }));
        };
        let placed_words = match out.state {
            "cancelled" => format!("Done. {}", out.in_words),
            "nothing_to_cancel" => out.in_words.clone(),
            "still_resting" => "Hyperliquid still shows the order, so it was NOT cancelled.".into(),
            "busy" | "rejected" => "Hyperliquid didn't take the cancel, so the order is still there.".into(),
            _ => "The cancel isn't confirmed on Hyperliquid, so the orders may still be there. Check your open orders.".into(),
        };
        let in_words = match ended_words {
            Some(w) if out.state == "nothing_to_cancel" => format!("Done. {w}"),
            Some(w) => format!("{placed_words} Ended: {w}"),
            None => placed_words,
        };
        let state = if out.state == "nothing_to_cancel" && !ended.is_empty() {
            "cancelled"
        } else {
            out.state
        };
        output(json!({
            "ready": state == "cancelled",
            "state": state,
            "in_words": in_words,
            "technical": {"oids": out.oids, "ended_waiting": ended_ids, "reason": out.reason, "signed_by": "kit_operator"},
        }))
    }
}

/// Without Orbit's key on Hyperliquid only waiting stop-losses end. Any stop-loss or take-profit
/// Hyperliquid lists on the market stays, and the person is told so, never a silent half. `None`:
/// none listed. A failed read says it couldn't check.
async fn left_without_key<V: Venue>(venue: &V, coin: &str, which: Which) -> Option<String> {
    match venue.open_orders(dex_of_coin(coin)).await {
        Ok(rows) => {
            let rows: Vec<OpenRow> = rows
                .into_iter()
                .filter(|r| r.is_protective_on(coin) && which.covers(r.kind))
                .collect();
            let named: Vec<String> = rows
                .iter()
                .filter_map(|r| {
                    Some(format!(
                        "your {} at {}",
                        kind_name(r.kind?),
                        r.trigger_px.as_ref()?.dollars()
                    ))
                })
                .collect();
            (!rows.is_empty()).then(|| {
                let what = if named.is_empty() {
                    "a stop-loss or take-profit".to_owned()
                } else {
                    named.join(" and ")
                };
                format!(
                    "Hyperliquid also lists {what} on {coin}. Orbit can't cancel it until its own key is on Hyperliquid, so it stays."
                )
            })
        }
        Err(_) => Some(format!(
            "Orbit couldn't check whether Hyperliquid lists other stop-loss or take-profit orders on {coin}; any there stay, because Orbit can't cancel them until its own key is on Hyperliquid."
        )),
    }
}

/// Reads the placement record (`asset` → oid → placement ms). A missing file is an empty
/// record; any other failure is an error, and the cleanup then cancels nothing.
pub(crate) fn registry_read(
    path: &std::path::Path,
) -> Result<std::collections::BTreeMap<u32, Placed>, &'static str> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "registry_unreadable"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(_) => Err("registry_unreadable"),
    }
}

/// Adds placed oids. One writer at a time in this process; the newest 256 per market are kept
/// (older ones can only be orders long gone).
pub(crate) fn registry_add(
    path: &std::path::Path,
    asset: u32,
    oids: &[u64],
    at_ms: u64,
) -> Result<(), &'static str> {
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _w = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = registry_read(path)?;
    let mine = all.entry(asset).or_default();
    for oid in oids {
        mine.insert(*oid, at_ms);
    }
    while mine.len() > 256 {
        let oldest = mine.iter().min_by_key(|(_, at)| **at).map(|(o, _)| *o);
        match oldest {
            Some(o) => {
                mine.remove(&o);
            }
            None => break,
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| "registry_unwritable")?;
    }
    crate::perms::write_private(
        path,
        &serde_json::to_vec(&all).map_err(|_| "registry_unwritable")?,
    )
    .map_err(|_| "registry_unwritable")
}

/// Did this outcome execute an action now (not a replayed duplicate, not reverted or pending)?
/// Any such action triggers the protection sweep, whatever its call shape: a package's close is a
/// harvest call named by its label, a manage call, or a close done outside Orbit that the next
/// action finds. The sweep itself decides from the exchange, never from the call.
pub(crate) fn executed_now(outcome: &crate::pipeline::ExecOutcome) -> bool {
    matches!(
        outcome,
        crate::pipeline::ExecOutcome::Executed(result)
            if !result.duplicate && result.status == "success"
    )
}

/// One market's result in a protection sweep.
#[derive(Debug)]
pub(crate) struct SweepRow {
    pub coin: String,
    pub asset: u32,
    pub outcome: CancelOutcome,
}

/// Cancels Orbit's leftover protective orders on every market whose position is now flat or gone,
/// or has turned to the other side.
///
/// Only orders in Orbit's own placement record (`placed`: asset → oid →
/// placement ms), placed before `close_ms`, are considered. Nothing is read
/// when there are none. The open orders are read once; a market is looked at
/// only when one of Orbit's reduce-only triggers still rests on it, and then
/// [`cancel_after_close`] reads the position, cancels only on a read that
/// says flat, and never touches an order Orbit did not place. An unreadable
/// book is `Err("open_orders_unreadable")`: nothing is cancelled.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn sweep_protection<V: Venue>(
    venue: &V,
    account: Address,
    operator: Address,
    close_ms: u64,
    placed: &std::collections::BTreeMap<u32, Placed>,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
    attempts: usize,
    gates: &(dyn Fn() -> Result<(), Refusal> + Send + Sync),
    now: &(dyn Fn() -> u64 + Send + Sync),
) -> Result<Vec<SweepRow>, &'static str> {
    let asset_of: std::collections::BTreeMap<u64, u32> = placed
        .iter()
        .flat_map(|(asset, oids)| {
            oids.iter()
                .filter(|(_, at)| **at < close_ms)
                .map(move |(oid, _)| (*oid, *asset))
        })
        .collect();
    if asset_of.is_empty() {
        return Ok(vec![]);
    }
    let book = open_orders_across(venue, placed.keys().copied())
        .await
        .map_err(|_| "open_orders_unreadable")?;
    let mut markets: std::collections::BTreeMap<String, u32> = Default::default();
    for row in &book {
        if let Some(asset) = asset_of.get(&row.oid)
            && row.is_protective_on(&row.coin)
        {
            markets.insert(row.coin.clone(), *asset);
        }
    }
    let mut out = Vec::with_capacity(markets.len());
    for (coin, asset) in markets {
        let Some(ours) = placed.get(&asset) else {
            continue;
        };
        let outcome = cancel_after_close(
            venue, account, &coin, operator, close_ms, ours, signer, nonces, attempts, gates, now,
        )
        .await;
        out.push(SweepRow {
            coin,
            asset,
            outcome,
        });
    }
    Ok(out)
}

/// Whether a protective order Orbit placed before `close_ms` is still open on the book. Only
/// then is there anything for a human to look at when Orbit can't sign a cancel.
pub(crate) fn leftover_ours(
    placed: &std::collections::BTreeMap<u32, Placed>,
    close_ms: u64,
    book: &[OpenRow],
) -> bool {
    book.iter().any(|row| {
        row.is_protective_on(&row.coin)
            && placed
                .values()
                .any(|oids| oids.get(&row.oid).is_some_and(|at| *at < close_ms))
    })
}

/// Whether `book`, read in full, shows that no order an entry of `entry_unix` can be about is open.
///
/// Any open stop-loss or take-profit counts, unless Orbit's own record shows it was placed after
/// the entry. One that isn't in the record counts too: the record can have gaps, and an order the
/// person placed looks the same.
///
/// An empty record shows nothing: then only the main market was read, and the record may be empty
/// because it couldn't be written.
///
/// Known limit: only the venues in the record are read (`open_orders_across`).
pub(crate) fn nothing_older_open(
    placed: &std::collections::BTreeMap<u32, Placed>,
    entry_unix: i64,
    book: &[OpenRow],
) -> bool {
    let placed_at = |oid: u64| placed.values().find_map(|oids| oids.get(&oid).copied());
    if placed.values().all(|oids| oids.is_empty()) {
        return false;
    }
    let entry_s = u64::try_from(entry_unix).unwrap_or(u64::MAX);
    !book.iter().any(|row| match placed_at(row.oid) {
        Some(at_ms) => at_ms / 1_000 <= entry_s,
        None => row.is_trigger,
    })
}

/// The words for a cleanup that cancelled leftover orders.
fn cleanup_words(rows: &[OpenRow], coin: &str) -> String {
    format!(
        "Your {coin} position is closed, so Orbit cancelled {} on {coin}.",
        named_rows(rows).unwrap_or_else(|| "its leftover stop-loss and take-profit".to_owned())
    )
}

/// Each order as "your stop-loss at $70,000.00"; `None` when none can be named.
fn named_rows(rows: &[OpenRow]) -> Option<String> {
    let named: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            Some(format!(
                "your {} at {}",
                kind_name(r.kind?),
                r.trigger_px.as_ref()?.dollars()
            ))
        })
        .collect();
    (!named.is_empty()).then(|| named.join(" and "))
}

/// The words for a position that turned round: what happened to the old side's orders.
fn turned_words(rows: &[OpenRow], coin: &str, long: bool, state: &str) -> String {
    let (now, before) = if long {
        ("long", "short")
    } else {
        ("short", "long")
    };
    let old = named_rows(rows).unwrap_or_else(|| "the stop-loss and take-profit".to_owned());
    let (may, still, them) = if rows.len() == 1 {
        ("it may", "is", "it")
    } else {
        ("they may", "are", "them")
    };
    match state {
        "cancelled" => format!(
            "Your {coin} position is now {now}, so Orbit cancelled {old} from the earlier {before}."
        ),
        "unconfirmed" => format!(
            "Your {coin} position is now {now}. Orbit couldn't confirm that it cancelled {old} from the earlier {before}, so {may} still be there. Check your open orders."
        ),
        _ => format!(
            "Your {coin} position is now {now}, but {old} from the earlier {before} {still} still there: Orbit couldn't cancel {them}. Check your open orders."
        ),
    }
}

impl Service {
    /// Hook to call right after `execute_action` has its outcome. When an action executed now on a
    /// HyperEVM Safe, Orbit's leftover stop-loss/take-profit on markets whose position is now flat
    /// or on the other side are cancelled in the background (see [`sweep_protection`]), so the action's own answer is
    /// never delayed or blocked. Results are written to the ledger; a stopped signer, a missing
    /// registration or a busy exchange are recorded, never raised.
    pub(crate) fn spawn_protection_sweep_after_action(
        &self,
        machine: &str,
        outcome: &crate::pipeline::ExecOutcome,
    ) -> bool {
        // The moment the action is known to have executed. Only orders placed before it are ever cancelled.
        executed_now(outcome)
            && self.spawn_protection_sweep(machine, crate::reads::hypercore::now())
    }

    /// Settles the entries that said an order of Orbit's might still be open, once a read of the
    /// open orders shows that none from then is ([`nothing_older_open`]). Nothing is read while there is no such entry.
    pub(crate) async fn settle_checked_leftovers(&self) {
        let settings = self.settings();
        for (machine, cfg) in &settings.machines {
            if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
                continue;
            }
            // The entries first, then the book: one written meanwhile waits for the next pass.
            let rows = crate::reliability::unchecked_sweeps(
                &self.inner.indexer.lock().unwrap_or_else(|p| p.into_inner()),
                machine,
            );
            if rows.is_empty() {
                continue;
            }
            let Ok(placed) = registry_read(&self.placed_registry(cfg.safe)) else {
                continue;
            };
            let venue = HttpVenue { safe: cfg.safe };
            let Ok(book) = open_orders_across(&venue, placed.keys().copied()).await else {
                continue;
            };
            let over = rows
                .into_iter()
                .filter(|op| nothing_older_open(&placed, op.created_unix, &book))
                .collect();
            crate::reliability::settle_sweeps(
                &self.inner.indexer.lock().unwrap_or_else(|p| p.into_inner()),
                over,
                "The stop-loss and take-profit orders open at the time are gone.",
            );
        }
    }

    /// The same clean-up for the actions reviews executed: an approval runs without this service,
    /// so the stop watch does it when the approval wakes it.
    pub(crate) fn spawn_protection_sweeps_after_reviews(&self) {
        for (machine, executed_ms) in crate::pipeline::take_reviewed_executions() {
            self.spawn_protection_sweep(&machine, executed_ms);
        }
    }

    fn spawn_protection_sweep(&self, machine: &str, close_ms: u64) -> bool {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return false;
        };
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return false;
        }
        let service = self.clone();
        let machine = machine.to_owned();
        tokio::spawn(async move {
            service
                .protection_sweep_after_action(&machine, close_ms)
                .await;
        });
        true
    }

    async fn protection_sweep_after_action(&self, machine: &str, close_ms: u64) {
        let Ok(cfg) = self.machine_cfg(machine) else {
            return;
        };
        let record = |state: &str, words: &str, asset: Option<u32>, oids: &[u64]| {
            self.record_protective(
                machine,
                &cfg.chain,
                format!(
                    "hl-close-unprotect-{}-{}",
                    crate::reads::hypercore::now(),
                    asset.map_or_else(|| "all".to_owned(), |a| a.to_string())
                ),
                state,
                words,
                json!({"asset": asset, "oids": oids, "after": "executed_action"}),
            );
        };
        let placed = match registry_read(&self.placed_registry(cfg.safe)) {
            Ok(all) => all,
            Err(_) => {
                record(
                    "registry_unreadable",
                    "Orbit couldn't read its record of the stop-loss and take-profit orders it placed, so it cancelled nothing. Check your open orders.",
                    None,
                    &[],
                );
                return;
            }
        };
        // Nothing Orbit placed: nothing to look at, and nothing is read.
        if !placed
            .values()
            .any(|oids| oids.values().any(|at| *at < close_ms))
        {
            return;
        }
        let venue = HttpVenue { safe: cfg.safe };
        // With no signer to cancel with, a row is only worth a human's attention when an order Orbit
        // placed is still open on the book (a public read, no signer needed). Otherwise there was
        // nothing to do: nothing is recorded, and earlier "didn't check" rows are settled quietly.
        let nothing_left = || async {
            matches!(open_orders_across(&venue, placed.keys().copied()).await, Ok(book) if !leftover_ours(&placed, close_ms, &book))
        };
        if crate::hl_monitor::key_stopped(&self.settings().state_dir(), cfg.safe) {
            if nothing_left().await {
                self.settle_unchecked_sweeps(machine);
                return;
            }
            record(
                "stopped",
                "Orbit's Hyperliquid signer is stopped for this Safe, and a stop-loss or take-profit order it placed is still open. Check your open orders.",
                None,
                &[],
            );
            return;
        }
        let local = match self.protective_local(machine, cfg.safe, 999).await {
            Ok(Ok(l)) => l,
            _ => {
                if nothing_left().await {
                    self.settle_unchecked_sweeps(machine);
                    return;
                }
                record(
                    "signer_not_registered",
                    "Orbit can't use its Hyperliquid signer here, and a stop-loss or take-profit order it placed is still open. Check your open orders.",
                    None,
                    &[],
                );
                return;
            }
        };
        let nonces =
            crate::hl_agent::Nonces::for_agent(&self.settings().state_dir(), local.operator);
        // The stop switch is read again immediately before a cancel is sent.
        // The pause does not apply: this finishes an exit that already ran.
        let state_dir = self.settings().state_dir();
        let gates = || {
            if crate::hl_agent::LocalStop::for_safe(&state_dir, cfg.safe).engaged() {
                Err(refuse(
                    "stopped",
                    "Orbit's Hyperliquid signer is stopped for this Safe.",
                ))
            } else {
                Ok(())
            }
        };
        let now_fn = crate::reads::hypercore::now;
        let rows = match sweep_protection(
            &venue,
            cfg.safe,
            local.operator,
            close_ms,
            &placed,
            local.signer.as_ref(),
            &nonces,
            3,
            &gates,
            &now_fn,
        )
        .await
        {
            Ok(rows) => rows,
            Err(state) => {
                record(
                    state,
                    "Orbit couldn't read your open Hyperliquid orders, so it left your stop-loss and take-profit orders as they are. Check your open orders.",
                    None,
                    &[],
                );
                return;
            }
        };
        for row in rows {
            let out = &row.outcome;
            if !close_cleanup_is_recorded(out.state) {
                continue;
            }
            let coin = &row.coin;
            let words = match out.state {
                "cancelled" => out.in_words.clone(),
                _ if out.reason.is_some() => out.reason.clone().unwrap_or_default(),
                "open_orders_unreadable" => format!("Orbit couldn't read your open {coin} orders, so it left your stop-loss and take-profit orders as they are. Check your open orders."),
                "position_unreadable" => format!("Orbit couldn't read your {coin} position, so it left its stop-loss and take-profit orders as they are. Check your open orders."),
                "stopped" => "Orbit's Hyperliquid signer is stopped for this Safe, so leftover stop-loss or take-profit orders were not cancelled.".into(),
                _ => format!("Orbit couldn't confirm that the leftover stop-loss or take-profit orders on {coin} were cancelled. Check your open orders."),
            };
            record(out.state, &words, Some(row.asset), &out.oids);
        }
    }
}

#[cfg(test)]
#[path = "protective_orders_tests.rs"]
mod tests;
