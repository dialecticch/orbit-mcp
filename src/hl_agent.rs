//! The guarded pipe through which Orbit signs Hyperliquid account changes with
//! the operator key, once the owners have registered that key as the Safe's
//! Hyperliquid agent.
//!
//! The owners approve the delegation once, as a reviewed Safe batch. After that
//! a leverage change is a sentence in chat and a click, not a wallet prompt.
//!
//! The Safe module does not constrain this key: a Hyperliquid agent is an
//! exchange-side authority that can send any L1 action the exchange accepts,
//! including orders. The guards below are code guards, not chain guards:
//!
//!  1. TYPE: [`AccountAction`] can only describe account settings. The one order
//!     this process can construct is [`crate::hl_exchange::ProtectiveOrder`], a
//!     reduce-only trigger whose side and size come from a position just read,
//!     with no reduce-only field to set false.
//!  2. SCOPE: [`in_scope`] re-checks the packed action's own `type` string
//!     before signing an account setting and refuses every order and cancel.
//!     [`protective_in_scope`] is the separate check for the protective pipe:
//!     every order reduce-only with a tp/sl trigger, no extra fields, one market
//!     and side; every cancel an order id Orbit just read.
//!     `the_key_cannot_grow_anything_wider_than_reduce_only_triggers_unnoticed`
//!     makes any wider variant or field fail the test build. The third layer is
//!     the exchange's own reduce-only enforcement.
//!  3. CONSENT: [`needs_a_human_click`] decides what the agent may do on its own
//!     say-so.
//!  4. NONCE: Hyperliquid runs a per-agent nonce state machine, so the last nonce
//!     used is persisted per agent and never reissued.
//!
//! The read-back rule (success is reading the setting back, never an HTTP 200)
//! lives with the caller, where the read is.

use crate::hl_exchange::{AccountAction, Pack};
// Only `sign_account_action` needs these, and it is write-only: in the
// read-only build they would be unused imports, which that build rejects.
#[cfg(feature = "write")]
use crate::hl_exchange::{connection_id, signing_hash};
use alloy::primitives::{Address, B256};

/// The only action types this key may ever put its signature on.
///
/// Both are account settings. `updateLeverage` covers cross/isolated and the
/// multiplier; `updateIsolatedMargin` moves margin in and out of one market.
/// Neither can place, modify or cancel an order, and neither can move value
/// off the account.
pub const ACCOUNT_SETTING_TYPES: [&str; 2] = ["updateLeverage", "updateIsolatedMargin"];

/// The `type` field of a packed action, if it has one.
pub fn action_type(packed: &Pack) -> Option<&str> {
    let Pack::Map(fields) = packed else {
        return None;
    };
    fields
        .iter()
        .find_map(|(key, value)| match (key.as_str(), value) {
            ("type", Pack::Str(name)) => Some(name.as_str()),
            _ => None,
        })
}

/// Guard 2. The packed action's own name must be one this key may sign. It
/// reads the bytes about to be hashed rather than the enum that produced them,
/// so it holds even if someone hand-builds a `Pack` or adds a variant.
pub fn in_scope(packed: &Pack) -> Result<&str, String> {
    match action_type(packed) {
        Some(name) if ACCOUNT_SETTING_TYPES.contains(&name) => Ok(name),
        Some(name) => Err(format!(
            "Orbit's Hyperliquid key signs account settings only, and `{name}` is not one. \
             Nothing was sent."
        )),
        None => Err(
            "this action has no type, so it cannot be checked against what Orbit's Hyperliquid \
             key is allowed to sign. Nothing was sent."
                .into(),
        ),
    }
}

/// The order ids Orbit has just read from the exchange as this account's
/// resting reduce-only trigger orders, by market. The only ids a cancel may name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JustRead(std::collections::BTreeSet<(u64, u64)>);

impl JustRead {
    pub fn from_rows(rows: impl IntoIterator<Item = (u32, u64)>) -> Self {
        Self(rows.into_iter().map(|(a, o)| (u64::from(a), o)).collect())
    }
    pub fn contains(&self, asset: u64, oid: u64) -> bool {
        self.0.contains(&(asset, oid))
    }
}

pub(crate) fn map_get<'a>(packed: &'a Pack, key: &str) -> Option<&'a Pack> {
    let Pack::Map(fields) = packed else {
        return None;
    };
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn keys_are(packed: &Pack, expected: &[&str]) -> bool {
    match packed {
        Pack::Map(fields) => {
            fields.len() == expected.len() && fields.iter().zip(expected).all(|((k, _), e)| k == e)
        }
        _ => false,
    }
}

/// Guard 2 for the protective pipe. Like [`in_scope`], it reads the bytes about
/// to be hashed, not the types that produced them.
///
/// It accepts exactly two shapes and nothing else:
///  - `order`: keys `type, orders, grouping` and no others (a `builder` field
///    would be a payment); grouping `positionTpsl` or `na`; at least one
///    order; every order exactly `a, b, p, s, r, t` with `r == true` and `t`
///    exactly `{trigger: {isMarket: bool, triggerPx: string, tpsl: tp|sl}}`;
///    all on one market and one side, so they all reduce the same position;
///  - `cancel`: keys `type, cancels`; every `{a, o}` one Orbit has just read
///    as this account's reduce-only trigger.
///
/// [`in_scope`] still refuses both, so the account-settings pipe can never sign
/// an order.
pub fn protective_in_scope<'a>(packed: &'a Pack, just_read: &JustRead) -> Result<&'a str, String> {
    let refuse = |why: &str| {
        Err(format!(
            "Orbit's Hyperliquid key places only reduce-only stop-loss and take-profit orders, and {why}. Nothing was sent."
        ))
    };
    match action_type(packed) {
        Some("order") => {
            if !keys_are(packed, &["type", "orders", "grouping"]) {
                return refuse("this order carries other fields");
            }
            match map_get(packed, "grouping") {
                Some(Pack::Str(g)) if crate::packages::PROTECTIVE_GROUPINGS.contains(&g.as_str()) => {}
                _ => return refuse("this grouping is not one Orbit places"),
            }
            let Some(Pack::Array(orders)) = map_get(packed, "orders") else {
                return refuse("this action has no list of orders");
            };
            if orders.is_empty() {
                return refuse("this action has no orders");
            }
            let mut market_and_side = None;
            for order in orders {
                // `c`, a client order id, is the only optional field: an id, never a power.
                let with_id = keys_are(order, &["a", "b", "p", "s", "r", "t", "c"]);
                if !keys_are(order, &["a", "b", "p", "s", "r", "t"]) && !with_id {
                    return refuse("an order carries other fields");
                }
                if with_id
                    && !matches!(map_get(order, "c"), Some(Pack::Str(c))
                        if c.len() == 34
                            && c.starts_with("0x")
                            && c[2..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
                {
                    return refuse("an order's client id is not one");
                }
                if map_get(order, "r") != Some(&Pack::Bool(true)) {
                    return refuse("an order is not reduce-only");
                }
                let (Some(Pack::UInt(asset)), Some(Pack::Bool(buy))) =
                    (map_get(order, "a"), map_get(order, "b"))
                else {
                    return refuse("an order does not name its market and side");
                };
                if !matches!(map_get(order, "p"), Some(Pack::Str(_)))
                    || !matches!(map_get(order, "s"), Some(Pack::Str(_)))
                {
                    return refuse("an order does not state its price and size");
                }
                let Some(t) = map_get(order, "t") else {
                    return refuse("an order has no trigger");
                };
                if !keys_are(t, &["trigger"]) {
                    return refuse("an order is not a trigger order");
                }
                let trigger = map_get(t, "trigger").expect("checked");
                if !keys_are(trigger, &["isMarket", "triggerPx", "tpsl"])
                    || !matches!(map_get(trigger, "isMarket"), Some(Pack::Bool(_)))
                    || !matches!(map_get(trigger, "triggerPx"), Some(Pack::Str(_)))
                    || !matches!(map_get(trigger, "tpsl"), Some(Pack::Str(k)) if k == "tp" || k == "sl")
                {
                    return refuse("an order is not a stop-loss or take-profit trigger");
                }
                // Numbers in the exchange's exact canonical form; a limit trigger
                // executes at its own trigger price, never at another one.
                let canonical = |v: Option<&Pack>| match v {
                    Some(Pack::Str(text)) => crate::hl_exchange::WireDecimal::parse(text)
                        .ok()
                        .filter(|d| d.as_str() == text)
                        .map(|_| text.clone()),
                    _ => None,
                };
                let (Some(p), Some(_), Some(trigger_px)) = (
                    canonical(map_get(order, "p")),
                    canonical(map_get(order, "s")),
                    canonical(map_get(trigger, "triggerPx")),
                ) else {
                    return refuse("an order's price or size is not an exact number");
                };
                if map_get(trigger, "isMarket") == Some(&Pack::Bool(false)) && p != trigger_px {
                    return refuse("a limit trigger's price is not its trigger price");
                }
                match market_and_side {
                    None => market_and_side = Some((*asset, *buy)),
                    Some(first) if first == (*asset, *buy) => {}
                    Some(_) => return refuse("the orders are not all on one market and one side"),
                }
            }
            Ok("order")
        }
        Some("cancel") => {
            if !keys_are(packed, &["type", "cancels"]) {
                return refuse("this cancel carries other fields");
            }
            let Some(Pack::Array(cancels)) = map_get(packed, "cancels") else {
                return refuse("this cancel has no list");
            };
            if cancels.is_empty() {
                return refuse("this cancel names no order");
            }
            for c in cancels {
                let (true, Some(Pack::UInt(asset)), Some(Pack::UInt(oid))) =
                    (keys_are(c, &["a", "o"]), map_get(c, "a"), map_get(c, "o"))
                else {
                    return refuse("a cancel is not a market and an order id");
                };
                if !just_read.contains(*asset, *oid) {
                    return refuse("a cancel names an order Orbit did not just read as one of this account's stop-loss or take-profit orders");
                }
            }
            Ok("cancel")
        }
        Some(name) => Err(format!(
            "Orbit's Hyperliquid key places only reduce-only stop-loss and take-profit orders here, and `{name}` is not one. Nothing was sent."
        )),
        None => Err(
            "this action has no type, so it cannot be checked against what Orbit's Hyperliquid key is allowed to sign. Nothing was sent."
                .into(),
        ),
    }
}

/// What the exchange reports for the market right now.
#[derive(Clone, Copy, Debug)]
pub struct CurrentSetting {
    pub cross: bool,
    pub leverage: u32,
}

/// Guard 3. Whether a change has to be clicked by a person.
///
/// Only lowering, or leaving, the leverage of a market already on cross margin
/// may be silent; everything else asks.
///
/// Margin mode changes where liquidation sits, so a switch either way always
/// asks a person. Both directions of a margin move ask too.
///
/// `current` is `None` when the exchange could not be read, and then everything
/// asks.
pub fn needs_a_human_click(action: &AccountAction, current: Option<CurrentSetting>) -> bool {
    match action {
        AccountAction::SetLeverage {
            cross: true,
            leverage,
            ..
        } => !current.is_some_and(|now| now.cross && *leverage <= now.leverage),
        // Margin mode changes are never silent, in either direction.
        AccountAction::SwitchToCross { .. } => true,
        AccountAction::SetLeverage { cross: false, .. }
        | AccountAction::SwitchToIsolated { .. } => true,
        AccountAction::AddIsolatedMargin { .. } | AccountAction::RemoveIsolatedMargin { .. } => {
            true
        }
    }
}

/// Guard 4. The nonce, which Hyperliquid tracks per agent.
///
/// Hyperliquid refuses a millisecond timestamp it has seen or one that runs
/// backwards, so the clock alone is not enough. The last nonce issued is kept
/// per agent and the next one is always strictly greater. It is written before
/// the action is sent: reusing a nonce that reached the exchange is the failure
/// to avoid; burning one that did not is free.
pub struct Nonces {
    path: std::path::PathBuf,
}

impl Nonces {
    /// One file per agent, in Orbit's own state directory.
    pub fn for_agent(state_dir: &std::path::Path, agent: Address) -> Self {
        Self {
            path: state_dir
                .join("hyperliquid")
                .join(format!("nonce-{}", hex_lower(agent))),
        }
    }

    /// The next nonce to use: the clock, or one past the last one issued,
    /// whichever is greater.
    pub fn next(&self, now_ms: u64) -> Result<u64, String> {
        // Read-then-write must be one step: protective orders and account
        // settings can be signed from concurrent calls, and two that read the
        // same record would issue the same nonce. Only the single MCP instance
        // signs Hyperliquid actions, so a process-wide lock covers every signer.
        // A poisoned lock is still a lock: the record on disk is the state.
        static ISSUING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _issuing = ISSUING.lock().unwrap_or_else(|e| e.into_inner());
        let last = match std::fs::read_to_string(&self.path) {
            Ok(text) => text.trim().parse::<u64>().unwrap_or(0),
            // No file is a first use, not a failure. Any other read error is a
            // failure: signing with a nonce not provably unused is what this
            // file exists to prevent.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => {
                return Err(format!(
                    "the record of Orbit's last Hyperliquid nonce could not be read ({e}), so a \
                     nonce cannot be shown to be unused. Nothing was sent."
                ));
            }
        };
        let next = now_ms.max(last.saturating_add(1));
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "the Hyperliquid nonce record could not be created ({e}). Nothing was sent."
                )
            })?;
        }
        crate::perms::write_private(&self.path, next.to_string().as_bytes()).map_err(|e| {
            format!("the Hyperliquid nonce record could not be written ({e}). Nothing was sent.")
        })?;
        Ok(next)
    }
}

fn hex_lower(address: Address) -> String {
    format!("{address:x}")
}

/// What the pipe produced: the exact body to POST, and the identifiers that
/// make it readable in the ledger afterwards. The caller records it; once Orbit
/// signs, the ledger is the only record of what was authorised.
pub struct SignedAction {
    pub body: serde_json::Value,
    pub connection_id: B256,
    pub nonce_ms: u64,
    pub action_type: String,
}

/// Build, check, sign and package one account change.
///
/// The agent never hands in a payload or a signature: it names a change, and
/// this constructs everything.
#[cfg(feature = "write")]
pub async fn sign_account_action(
    action: &AccountAction,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &Nonces,
    now_ms: u64,
) -> Result<SignedAction, String> {
    let packed = action.to_pack()?;
    let action_type = in_scope(&packed)?.to_owned();
    let nonce_ms = nonces.next(now_ms)?;
    let connection = connection_id(&packed, nonce_ms);
    let signature = signer
        .sign_hash(&signing_hash(connection))
        .await
        .map_err(|e| format!("Orbit could not sign the change with its operator key: {e}"))?;
    let body = crate::hl_exchange::request_body(
        &packed,
        nonce_ms,
        &alloy::hex::encode(signature.as_bytes()),
    )
    .map_err(|_| {
        "Orbit produced a signature Hyperliquid would not accept, so nothing was sent.".to_owned()
    })?;
    Ok(SignedAction {
        body,
        connection_id: connection,
        nonce_ms,
        action_type,
    })
}

/// Build, check, sign and package one protective action. Same pipe as
/// [`sign_account_action`] (same nonce record, same signing), with the
/// protective scope instead of the settings scope. No consent click: these
/// orders can only reduce; the caller restates them in words.
#[cfg(feature = "write")]
pub async fn sign_protective_action(
    action: &crate::hl_exchange::ProtectiveAction,
    just_read: &JustRead,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &Nonces,
    now_ms: u64,
) -> Result<SignedAction, String> {
    let packed = action.to_pack()?;
    let action_type = protective_in_scope(&packed, just_read)?.to_owned();
    let nonce_ms = nonces.next(now_ms)?;
    let connection = connection_id(&packed, nonce_ms);
    let signature = signer
        .sign_hash(&signing_hash(connection))
        .await
        .map_err(|e| format!("Orbit could not sign the order with its operator key: {e}"))?;
    let body = crate::hl_exchange::request_body(
        &packed,
        nonce_ms,
        &alloy::hex::encode(signature.as_bytes()),
    )
    .map_err(|_| {
        "Orbit produced a signature Hyperliquid would not accept, so nothing was sent.".to_owned()
    })?;
    Ok(SignedAction {
        body,
        connection_id: connection,
        nonce_ms,
        action_type,
    })
}

/// The half of revoke Orbit can perform and prove: stop using the key locally,
/// verified by reading the file back. Removing the agent at Hyperliquid is not
/// done here, and the tool says so rather than implying the registration is
/// gone.
pub struct LocalStop {
    path: std::path::PathBuf,
}

/// Issue 199 Y4: the activity line when an executed re-add lifted a removal's stop. It says only
/// what Orbit saw: the wallet's own batch, executed.
pub const READD_LIFT_ACTIVITY: &str =
    "Your wallet added Orbit's Hyperliquid key back, so Orbit uses it again.";

/// How many lifts the record keeps; the activity page reads them.
const LIFTS_KEPT: usize = 50;

fn lifts_path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("hyperliquid").join("readd-lifts.jsonl")
}

/// Record that an executed re-add lifted the stop on `safe` (issue 199 Y4), so the owner sees it
/// in Activity. Only the newest [`LIFTS_KEPT`] are kept.
pub fn record_readd_lift(
    state_dir: &std::path::Path,
    safe: Address,
    chain: &str,
    at_ms: u64,
) -> std::io::Result<()> {
    let path = lifts_path(state_dir);
    let mut rows = readd_lifts(state_dir);
    rows.push(serde_json::json!({"safe": format!("{safe:#x}"), "chain": chain, "at_ms": at_ms}));
    let keep = rows.len().saturating_sub(LIFTS_KEPT);
    let body: String = rows[keep..].iter().map(|r| format!("{r}\n")).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("jsonl.tmp");
    std::fs::write(&tmp, body)?;
    std::fs::rename(tmp, path)
}

/// The recorded lifts, oldest first; an unreadable line is skipped.
pub fn readd_lifts(state_dir: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(lifts_path(state_dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The cause of a stop that names none of those below, and of every stop but a removal's and a
/// deliberate one before 0.1.20: who made it isn't known, so only the owner's resume lifts it.
const STOPPED: &[u8] = b"stopped";

/// The cause an alert about orders Orbit didn't send records. The only one that goes with its
/// alert.
const ALERT: &str = "alert";

/// The cause recorded when the owner declined Orbit's signer and its key is listed anyway. Kept by
/// everything but a deliberate stop; only the owner's resume lifts it.
const DECLINED: &str = "declined";

/// C1: the cause a stop made on purpose records (the stop tool, `orbit hyperliquid stop`). Kept by
/// any later plain engage, so "I placed these" never lifts it, whichever process wrote last.
const DELIBERATE: &str = "deliberate";

/// The cause an executed removal records: the removal it came from.
pub fn removal_cause(removal_created_at_ms: u64) -> String {
    format!("removal:{removal_created_at_ms}")
}

impl LocalStop {
    pub fn for_safe(state_dir: &std::path::Path, safe: Address) -> Self {
        Self {
            path: state_dir
                .join("hyperliquid")
                .join(format!("stopped-{}", hex_lower(safe))),
        }
    }

    /// True when Orbit has been told to stop signing for this Safe. A read that
    /// fails answers true: an unreadable stop-flag is never permission.
    pub fn engaged(&self) -> bool {
        match std::fs::metadata(&self.path) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        }
    }

    pub fn engage(&self) -> Result<(), String> {
        self.engage_with_unless(STOPPED, |current| {
            matches!(current, Some(DELIBERATE | DECLINED))
        })
    }

    /// The alert's stop. One already on, whatever its cause, stays as it is and isn't the alert's.
    pub fn engage_for_alert(&self) -> Result<(), String> {
        self.engage_with_unless(ALERT.as_bytes(), |_| true)
    }

    /// The stop for a signer the owner declined. It takes over an alert's stop, so the end of the
    /// alert doesn't lift it.
    pub fn engage_declined(&self) -> Result<(), String> {
        self.engage_with_unless(DECLINED.as_bytes(), |current| {
            matches!(current, Some(DELIBERATE | DECLINED))
        })
    }

    /// The stop is on and an alert made it. False for a cause that is missing, unreadable or from
    /// an earlier version.
    pub fn is_alerts_own(&self) -> bool {
        self.cause().as_deref() == Some(ALERT)
    }

    /// C1: a stop made on purpose. Only the owner's resume lifts it; answering an alert never does.
    pub fn engage_deliberate(&self) -> Result<(), String> {
        self.engage_with(DELIBERATE.as_bytes())
    }

    /// The stop is on and was made on purpose ([`Self::engage_deliberate`]).
    pub fn is_deliberate(&self) -> bool {
        self.cause().as_deref() == Some(DELIBERATE)
    }

    /// When the stop was last engaged (its file's modification time), in unix seconds.
    pub fn since_unix(&self) -> Option<i64> {
        let modified = std::fs::metadata(&self.path).ok()?.modified().ok()?;
        let secs = modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        i64::try_from(secs).ok()
    }

    /// The stop an executed removal of Orbit's key engages. The file names that removal, so a
    /// later re-add of Orbit's key can tell this stop apart from any other (issue 199). Every
    /// other stop, and any later engage, writes the plain cause and is never lifted that way.
    /// A stop already on for another reason (or whose cause can't be read) is kept as it is: the
    /// removal never turns a person's stop into one a re-add could lift.
    pub fn engage_for_removal(&self, removal_created_at_ms: u64) -> Result<(), String> {
        let cause = removal_cause(removal_created_at_ms);
        self.engage_with_unless(cause.as_bytes(), |current| match current {
            None => true,
            // The owner's removal takes over an alert's stop, which goes with its alert.
            Some(c) => c != ALERT && !c.starts_with("removal:"),
        })
    }

    /// What engaged the stop: `None` when it is off or its file can't be read (the stop then
    /// stays on, and only the owner's resume lifts it).
    pub fn cause(&self) -> Option<String> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
    }

    /// Lift the stop only while its cause is still `expected`: a stop engaged for any other
    /// reason in the meantime stays on. `Ok(false)`: nothing lifted. The check and the removal
    /// happen under the stop's lock, which every engage also takes, so a person's stop can't
    /// land between them and be removed with the old one.
    pub fn release_if_cause(&self, expected: &str) -> Result<bool, String> {
        self.release_if_cause_with(expected, || {})
    }

    /// `release_if_cause`, running `between` after the cause check and before the removal,
    /// with the lock held: the window a test needs to reach.
    fn release_if_cause_with(
        &self,
        expected: &str,
        between: impl FnOnce(),
    ) -> Result<bool, String> {
        let _lock = self
            .lock()
            .map_err(|e| format!("the stop could not be lifted ({e})."))?;
        if self.cause().as_deref() != Some(expected) {
            return Ok(false);
        }
        between();
        self.remove().map(|()| true)
    }

    /// The stop's own lock: an advisory `flock` on `stopped-<safe>.lock` beside it, so the
    /// server and a CLI run never interleave a change to the same stop. Waits up to 5 s.
    fn lock(&self) -> std::io::Result<crate::file_lock::ExclusiveFileLock> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let lock_path = self.path.with_extension("lock");
        let started = std::time::Instant::now();
        loop {
            let mut opts = std::fs::OpenOptions::new();
            opts.create(true).truncate(false).read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            match crate::file_lock::ExclusiveFileLock::try_lock(opts.open(&lock_path)?)? {
                Some(lock) => return Ok(lock),
                None if started.elapsed() < std::time::Duration::from_secs(5) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                None => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "another Orbit process is changing it",
                    ));
                }
            }
        }
    }

    fn engage_with(&self, cause: &[u8]) -> Result<(), String> {
        self.engage_with_unless(cause, |_| false)
    }

    /// Engage with `cause`, unless `keep` says the stop already on (its cause, `None` when it
    /// can't be read) stays as it is. Decided under the stop's lock.
    fn engage_with_unless(
        &self,
        cause: &[u8],
        keep: impl FnOnce(Option<&str>) -> bool,
    ) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Orbit could not record the stop ({e}), so it is NOT stopped. Remove its Hyperliquid registration at the exchange instead."))?;
        }
        // Take the lock so a conditional lift can't remove this stop between its check and its
        // removal. If the lock can't be had, the stop is written anyway: stopping never waits
        // on a lift.
        let _lock = self.lock().ok();
        if self.engaged() && keep(self.cause().as_deref()) {
            return Ok(());
        }
        crate::perms::write_private(&self.path, cause)
            .map_err(|e| format!("Orbit could not record the stop ({e}), so it is NOT stopped. Remove its Hyperliquid registration at the exchange instead."))?;
        // Read it back: this half is only worth anything if it is verifiable.
        if !self.engaged() {
            return Err(
                "Orbit recorded the stop but could not read it back, so it is not proven. Remove its Hyperliquid registration at the exchange instead."
                    .into(),
            );
        }
        Ok(())
    }

    /// Lifts the stop only if it is the alert's own ([`Self::engage_for_alert`]). False when it
    /// was off or has another cause.
    pub fn release_alerts_own(&self) -> Result<bool, String> {
        self.release_if_cause(ALERT)
    }

    pub fn release(&self) -> Result<(), String> {
        let _lock = self
            .lock()
            .map_err(|e| format!("the stop could not be lifted ({e})."))?;
        self.remove()
    }

    fn remove(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("the stop could not be lifted ({e}).")),
        }
    }
}

/// Whether Orbit may sign for this Safe at all: the configured operator must
/// be one of the agents Hyperliquid currently lists, and not an expired one.
///
/// Deliberately not `eligible_signers`, which also requires the agent to be a
/// Safe owner (the pasted-signature path); the operator is never an owner, and
/// the authority checked here is "the owners registered this key".
pub fn operator_is_registered(
    agents: &[crate::reads::hypercore::ExtraAgent],
    operator: Address,
    now_ms: u64,
) -> Result<String, String> {
    match agents.iter().find(|a| a.address == operator) {
        // An expiry that was there and could not be read is not "no expiry";
        // `None` alone cannot tell those apart.
        Some(agent) if agent.expiry_unreadable => Err(
            "Hyperliquid reported an expiry for Orbit's registration that could not be read, so whether it is still valid cannot be established. Nothing was sent."
                .into(),
        ),
        Some(agent) if agent.valid_until_ms.is_none_or(|until| until > now_ms) => {
            Ok(agent.name.clone())
        }
        Some(_) => Err(
            "Orbit's Hyperliquid registration has expired, so it cannot make account changes. \
             Register it again to restore it."
                .into(),
        ),
        None => Err(
            "Orbit is not registered as a Hyperliquid signer for this Safe, so it cannot make \
             account changes. Register it once with your approval in the Safe, and afterwards changes \
             need no wallet."
                .into(),
        ),
    }
}

/// The one rule for "is a Hyperliquid signer registered for this Safe", used by
/// both the account-settings view and the signer-status view.
///
/// A signer counts when Hyperliquid lists it, its registration has not lapsed
/// (an unreadable expiry is not "no expiry"), and it is either one of the
/// Safe's owner wallets (the pasted-signature route) or Orbit's own operator
/// wallet (the route that needs no wallet).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignerView {
    /// Current owner wallets that are listed and still valid.
    pub owner_signers: Vec<(Address, String)>,
    /// Orbit's operator, when it is listed and still valid.
    pub operator: Option<(Address, String)>,
    /// Listed owner or operator registrations that have lapsed (or whose
    /// expiry cannot be read).
    pub lapsed: Vec<Address>,
}

pub fn signer_view(
    agents: &[crate::reads::hypercore::ExtraAgent],
    owners: &[Address],
    operator: Option<Address>,
    now_ms: u64,
) -> SignerView {
    let mut view = SignerView::default();
    for a in agents {
        let is_owner = owners.contains(&a.address);
        let is_operator = operator == Some(a.address);
        if !is_owner && !is_operator {
            continue;
        }
        let valid = !a.expiry_unreadable && a.valid_until_ms.is_none_or(|until| until > now_ms);
        if !valid {
            view.lapsed.push(a.address);
        } else {
            if is_owner {
                view.owner_signers.push((a.address, a.name.clone()));
            }
            if is_operator {
                view.operator = Some((a.address, a.name.clone()));
            }
        }
    }
    view
}

/// One sentence per state, shared by both views so they say the same thing.
pub const SIGNER_EXPIRED_SUMMARY: &str = "The Hyperliquid signer registration has expired, so changes can't be made. Register a signer again to restore it.";
/// The one tool that lets a stopped signer act again.
pub const RESUME_NEXT: &str = "set_hyperliquid_agent_stopped with stopped false lets it act again once the owner signs; the first call returns their signing link (or they choose Hyperliquid on the owner page).";

/// Why Orbit's Hyperliquid signer can't act, read from Hyperliquid itself
/// rather than assumed from the local stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCause {
    /// Hyperliquid no longer lists Orbit's signer for this Safe: resuming
    /// would not help; it must be registered again.
    NotRegistered,
    /// Hyperliquid lists it (or couldn't be read): the local stop is the
    /// cause, and resuming lets it act.
    LocalStop,
}

/// The cause from Hyperliquid's list of the Safe's signers; a failed read keeps
/// the local stop as the cause.
pub fn stop_cause(
    agents: Option<&[crate::reads::hypercore::ExtraAgent]>,
    operator: Option<Address>,
    now_ms: u64,
) -> StopCause {
    let (Some(agents), Some(op)) = (agents, operator) else {
        return StopCause::LocalStop;
    };
    match agents.iter().find(|a| a.address == op) {
        None => StopCause::NotRegistered,
        // Expired, read exactly. An unreadable expiry is not called gone.
        Some(a) if !a.expiry_unreadable && a.valid_until_ms.is_some_and(|u| u <= now_ms) => {
            StopCause::NotRegistered
        }
        Some(_) => StopCause::LocalStop,
    }
}

/// The words for a signer Hyperliquid no longer lists.
pub const NOT_REGISTERED_SENTENCE: &str = "Orbit's Hyperliquid signer is no longer registered for this Safe at Hyperliquid, so Orbit can't act there. Nothing was sent.";

/// What to do about it.
pub const REGISTER_AGAIN_NEXT: &str = "prepare_hyperliquid_signer registers Orbit's wallet again in one owner-approved Safe transaction. If Orbit stopped because its key was removed, that re-add lifts the stop by itself once executed, with no further signature, provided it comes soon after the removal and no orders alert is open. If get_hyperliquid_signer_status still shows Orbit stopped after that, set_hyperliquid_agent_stopped with stopped false, signed by the owner, lets it act.";

pub const SIGNER_STOPPED_SUMMARY: &str = "Orbit has stopped using its Hyperliquid key for this wallet. Until you let it use the key again with your wallet, it won't change leverage or margin, and won't place or cancel stop-loss and take-profit orders. Orders your agent sends through your wallet are not held back; your limits still apply to them, but a position opened now has no stop-loss from Orbit until then.";
/// [`SIGNER_STOPPED_SUMMARY`] after its first sentence: for a place whose title already says it.
pub const SIGNER_STOPPED_DETAIL: &str = "Until you let it use the key again with your wallet, it won't change leverage or margin, and won't place or cancel stop-loss and take-profit orders. Orders your agent sends through your wallet are not held back; your limits still apply to them, but a position opened now has no stop-loss from Orbit until then.";
pub const OPERATOR_READY_SUMMARY: &str =
    "Orbit can apply Hyperliquid account changes for you; nothing more to register.";

impl SignerView {
    /// `registered | stopped | expired | not_registered`.
    ///
    /// The local stop switch only silences Orbit's own signer, so it reads
    /// `stopped` when Orbit's signer is what is registered and no owner wallet
    /// can sign instead; it never reads `registered` while Orbit is stopped.
    pub fn state(&self, stopped: bool) -> &'static str {
        if !self.owner_signers.is_empty() {
            "registered"
        } else if self.operator.is_some() {
            if stopped { "stopped" } else { "registered" }
        } else if !self.lapsed.is_empty() {
            "expired"
        } else {
            "not_registered"
        }
    }
}

#[cfg(test)]
mod stop_cause_tests {
    use super::*;

    fn agent(address: Address, valid_until_ms: Option<u64>) -> crate::reads::hypercore::ExtraAgent {
        crate::reads::hypercore::ExtraAgent {
            address,
            name: "orbit".into(),
            valid_until_ms,
            expiry_unreadable: false,
        }
    }

    /// A deregistered signer must be reported as such, not blamed on a local stop.
    #[test]
    fn a_signer_hyperliquid_no_longer_lists_is_the_cause() {
        let op = Address::repeat_byte(1);
        let other = agent(Address::repeat_byte(2), None);
        assert_eq!(
            stop_cause(Some(std::slice::from_ref(&other)), Some(op), 10),
            StopCause::NotRegistered
        );
        assert_eq!(
            stop_cause(Some(&[agent(op, Some(5))]), Some(op), 10),
            StopCause::NotRegistered,
            "expired"
        );
        assert_eq!(
            stop_cause(Some(&[agent(op, None)]), Some(op), 10),
            StopCause::LocalStop
        );
        let mut unreadable = agent(op, None);
        unreadable.expiry_unreadable = true;
        assert_eq!(
            stop_cause(Some(&[unreadable]), Some(op), 10),
            StopCause::LocalStop
        );
        // Hyperliquid couldn't be read: never guessed worse.
        assert_eq!(stop_cause(None, Some(op), 10), StopCause::LocalStop);
        assert_eq!(stop_cause(Some(&[other]), None, 10), StopCause::LocalStop);
        // The real tool is named, never `resume_hyperliquid_agent`.
        for words in [RESUME_NEXT, REGISTER_AGAIN_NEXT] {
            assert!(words.contains("set_hyperliquid_agent_stopped"), "{words}");
            assert!(!words.contains("resume_hyperliquid_agent"), "{words}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The enum cannot express an order today; this asserts the bytes anyway, so
    /// a future variant that passes every other check still fails here.
    #[test]
    fn only_account_settings_can_be_signed_and_anything_else_is_named_and_refused() {
        for action in [
            AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 5,
            },
            AccountAction::SwitchToIsolated {
                asset: 1,
                leverage: 3,
            },
            AccountAction::SwitchToCross {
                asset: 1,
                leverage: 3,
            },
            AccountAction::AddIsolatedMargin {
                asset: 1,
                usdc: "10".into(),
            },
            AccountAction::RemoveIsolatedMargin {
                asset: 1,
                usdc: "10".into(),
            },
        ] {
            let packed = action.to_pack().expect("packs");
            let name = in_scope(&packed).expect("every account action is in scope");
            assert!(ACCOUNT_SETTING_TYPES.contains(&name));
        }

        // An order, hand-built the way a future caller might: the shape the key
        // must never sign, refused by name so the refusal can be read.
        let order = Pack::Map(vec![
            ("type".into(), Pack::Str("order".into())),
            ("grouping".into(), Pack::Str("na".into())),
        ]);
        let why = in_scope(&order).expect_err("an order must never be signable");
        assert!(why.contains("`order` is not one"), "{why}");
        assert!(why.contains("Nothing was sent."), "{why}");

        for forbidden in ["usdSend", "withdraw3", "spotSend", "cancel", "batchModify"] {
            let packed = Pack::Map(vec![("type".into(), Pack::Str(forbidden.into()))]);
            assert!(
                in_scope(&packed).is_err(),
                "{forbidden} must never be signable by Orbit's key"
            );
        }

        // An action with no type at all is refused rather than passed through.
        assert!(in_scope(&Pack::Map(vec![])).is_err());
        assert!(in_scope(&Pack::Str("order".into())).is_err());
    }

    /// Every shape the key can sign is checked. Every match below is exhaustive,
    /// with no `..` on `ProtectiveOrder`'s fields, so adding a variant to
    /// `AccountAction` or `ProtectiveAction`, a field to `ProtectiveOrder`, or a
    /// variant to `Pack` stops the test build compiling. Then every shape is
    /// packed and its bytes asserted: any `order` the key can produce is
    /// reduce-only with a trigger, and passes the protective scope while failing
    /// the account-settings scope.
    #[test]
    fn the_key_cannot_grow_anything_wider_than_reduce_only_triggers_unnoticed() {
        use crate::hl_exchange::{
            CancelProtective, PositionToGuard, ProtectiveAction, ProtectiveGrouping,
            ProtectiveOrder, WireDecimal,
        };
        use crate::packages::ProtectiveKind;
        fn every_variant(action: &AccountAction) -> &'static str {
            match action {
                AccountAction::SetLeverage { .. } => "set_leverage",
                AccountAction::SwitchToIsolated { .. } => "switch_to_isolated",
                AccountAction::SwitchToCross { .. } => "switch_to_cross",
                AccountAction::AddIsolatedMargin { .. } => "add_isolated_margin",
                AccountAction::RemoveIsolatedMargin { .. } => "remove_isolated_margin",
            }
        }
        fn every_protective_variant(action: &ProtectiveAction) -> &'static str {
            match action {
                ProtectiveAction::Place {
                    orders: _,
                    grouping: _,
                } => "place_reduce_only_triggers",
                ProtectiveAction::Cancel { cancels: _ } => "cancel_protective",
            }
        }
        fn every_kind(kind: ProtectiveKind) -> &'static str {
            match kind {
                ProtectiveKind::StopLoss => "sl",
                ProtectiveKind::TakeProfit => "tp",
            }
        }
        fn every_pack_shape(p: &Pack) -> &'static str {
            match p {
                Pack::Str(_) => "str",
                Pack::UInt(_) => "uint",
                Pack::Int(_) => "int",
                Pack::Bool(_) => "bool",
                Pack::Map(_) => "map",
                Pack::Array(_) => "array",
            }
        }
        assert_eq!(every_pack_shape(&Pack::Array(vec![])), "array");
        fn every_grouping(g: ProtectiveGrouping) -> &'static str {
            match g {
                ProtectiveGrouping::PositionTpsl => "positionTpsl",
                ProtectiveGrouping::Na => "na",
            }
        }
        // No `..` in that helper: a new field on the order (a reduce-only
        // flag, a caller-chosen side or size) is a compile error there, and
        // a renamed one fails here.
        let sample = ProtectiveOrder::guarding(
            &PositionToGuard::from_signed_size(159, "1", 2).unwrap(),
            ProtectiveKind::StopLoss,
            WireDecimal::parse("40").unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(
            sample.every_field_for_the_guard_test(),
            [
                "asset",
                "is_buy",
                "size",
                "kind",
                "trigger_px",
                "worst_px",
                "cloid"
            ],
            "ProtectiveOrder changed shape: re-review layer 1 of the reduce-only invariant"
        );
        let named = [
            every_variant(&AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 1,
            }),
            every_variant(&AccountAction::SwitchToIsolated {
                asset: 0,
                leverage: 1,
            }),
            every_variant(&AccountAction::SwitchToCross {
                asset: 0,
                leverage: 1,
            }),
            every_variant(&AccountAction::AddIsolatedMargin {
                asset: 0,
                usdc: "1".into(),
            }),
            every_variant(&AccountAction::RemoveIsolatedMargin {
                asset: 0,
                usdc: "1".into(),
            }),
        ];
        assert_eq!(
            named.len(),
            5,
            "a variant was added or removed: check it against ACCOUNT_SETTING_TYPES and the \
             consent rule before letting this key sign it"
        );

        // Every protective shape: both sides, both kinds, both groupings,
        // limit and curator-market execution.
        let mut produced = 0;
        for signed_size in ["2.5", "-2.5"] {
            let position = PositionToGuard::from_signed_size(159, signed_size, 2).unwrap();
            for grouping in [ProtectiveGrouping::PositionTpsl, ProtectiveGrouping::Na] {
                for slippage in [None, Some(500)] {
                    let orders: Vec<ProtectiveOrder> =
                        [ProtectiveKind::StopLoss, ProtectiveKind::TakeProfit]
                            .into_iter()
                            .map(|k| {
                                let _ = every_kind(k);
                                ProtectiveOrder::guarding(
                                    &position,
                                    k,
                                    WireDecimal::parse("40").unwrap(),
                                    slippage,
                                )
                                .unwrap()
                            })
                            .collect();
                    let _ = every_grouping(grouping);
                    let action = ProtectiveAction::Place { orders, grouping };
                    let _ = every_protective_variant(&action);
                    let packed = action.to_pack().unwrap();
                    let Some(Pack::Array(wire)) = map_get(&packed, "orders") else {
                        panic!()
                    };
                    for order in wire {
                        assert_eq!(
                            map_get(order, "r"),
                            Some(&Pack::Bool(true)),
                            "every order is reduce-only"
                        );
                        assert!(
                            map_get(order, "t")
                                .and_then(|t| map_get(t, "trigger"))
                                .is_some(),
                            "every order is a trigger"
                        );
                    }
                    assert!(
                        in_scope(&packed).is_err(),
                        "the settings pipe never signs an order"
                    );
                    assert_eq!(
                        protective_in_scope(&packed, &JustRead::default()),
                        Ok("order")
                    );
                    produced += 1;
                }
            }
        }
        assert_eq!(produced, 8);
        let cancel = ProtectiveAction::Cancel {
            cancels: vec![CancelProtective { asset: 159, oid: 7 }],
        };
        let _ = every_protective_variant(&cancel);
        let packed = cancel.to_pack().unwrap();
        assert!(
            in_scope(&packed).is_err(),
            "the settings pipe never signs a cancel"
        );
        let just_read = JustRead::from_rows([(159, 7)]);
        assert_eq!(protective_in_scope(&packed, &just_read), Ok("cancel"));
        // Account settings are not protective actions either.
        let setting = AccountAction::SetLeverage {
            asset: 0,
            cross: true,
            leverage: 2,
        }
        .to_pack()
        .unwrap();
        assert!(protective_in_scope(&setting, &just_read).is_err());
    }

    /// What the agent may do without asking, and what it may not. Margin mode
    /// changes move where liquidation sits, so they are never silent.
    #[test]
    fn the_agent_can_never_lift_its_own_pause_or_touch_an_isolated_market_unasked() {
        let cross_ten = Some(CurrentSetting {
            cross: true,
            leverage: 10,
        });
        let isolated_ten = Some(CurrentSetting {
            cross: false,
            leverage: 10,
        });
        // Switching to cross always asks, at ANY multiplier: it is what lets
        // the agent open perp positions again.
        for leverage in [1, 10, 20] {
            assert!(
                needs_a_human_click(
                    &AccountAction::SwitchToCross { asset: 0, leverage },
                    isolated_ten
                ),
                "switching to cross releases the owner's brake and must never be silent"
            );
            assert!(needs_a_human_click(
                &AccountAction::SwitchToCross { asset: 0, leverage },
                cross_ten
            ));
        }
        // A market that is currently ISOLATED cannot be moved silently by the
        // other route either, even though the multiplier only goes down.
        assert!(needs_a_human_click(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 2
            },
            isolated_ten
        ));
        // The one silent case: already cross, and not raising.
        assert!(!needs_a_human_click(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 2
            },
            cross_ten
        ));
        assert!(!needs_a_human_click(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 10
            },
            cross_ten
        ));
    }

    #[test]
    fn only_a_change_that_lowers_risk_goes_through_without_a_click() {
        let at_ten = Some(CurrentSetting {
            cross: true,
            leverage: 10,
        });
        // Lowering, and levelling: no click.
        assert!(!needs_a_human_click(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 2
            },
            at_ten
        ));
        // Switching to cross is not silent: it lifts the pause.
        assert!(needs_a_human_click(
            &AccountAction::SwitchToCross {
                asset: 0,
                leverage: 10
            },
            at_ten
        ));
        // Raising: click.
        assert!(needs_a_human_click(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 20
            },
            at_ten
        ));
        // Isolated in any form: click, because it moves where liquidation sits.
        assert!(needs_a_human_click(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: false,
                leverage: 2
            },
            at_ten
        ));
        assert!(needs_a_human_click(
            &AccountAction::SwitchToIsolated {
                asset: 0,
                leverage: 2
            },
            at_ten
        ));
        // Money moving, either direction: click.
        for action in [
            AccountAction::AddIsolatedMargin {
                asset: 0,
                usdc: "5".into(),
            },
            AccountAction::RemoveIsolatedMargin {
                asset: 0,
                usdc: "5".into(),
            },
        ] {
            assert!(needs_a_human_click(&action, at_ten));
        }
        // An unreadable starting point cannot be shown to be a reduction, so
        // every change asks: "could not read" must not become "lower".
        for action in [
            AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 1,
            },
            AccountAction::SwitchToCross {
                asset: 0,
                leverage: 1,
            },
        ] {
            assert!(
                needs_a_human_click(&action, None),
                "a change from an unknown setting must never be silent"
            );
        }
    }

    /// The nonce never repeats, never goes backwards, and survives a clock that
    /// does both.
    #[test]
    fn a_nonce_is_never_reissued_even_when_the_clock_repeats_or_steps_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agent = Address::repeat_byte(7);
        let nonces = Nonces::for_agent(dir.path(), agent);

        assert_eq!(nonces.next(1_700_000_000_000).unwrap(), 1_700_000_000_000);
        // Same millisecond, twice: the second must move.
        assert_eq!(nonces.next(1_700_000_000_000).unwrap(), 1_700_000_000_001);
        assert_eq!(nonces.next(1_700_000_000_000).unwrap(), 1_700_000_000_002);
        // The clock steps back an hour. The nonce does not.
        assert_eq!(nonces.next(1_699_999_000_000).unwrap(), 1_700_000_000_003);
        // The clock catches up and overtakes: the clock wins again.
        assert_eq!(nonces.next(1_700_000_005_000).unwrap(), 1_700_000_005_000);

        // A different agent keeps its own count.
        let other = Nonces::for_agent(dir.path(), Address::repeat_byte(8));
        assert_eq!(other.next(1_600_000_000_000).unwrap(), 1_600_000_000_000);

        // And the record survives a restart: a fresh handle reads the file.
        let reopened = Nonces::for_agent(dir.path(), agent);
        assert_eq!(reopened.next(1).unwrap(), 1_700_000_005_001);
    }

    /// Protective orders and settings can be signed from concurrent calls in one
    /// process. Same agent, same millisecond, many threads: every nonce is
    /// distinct.
    #[test]
    fn concurrent_calls_never_share_a_nonce() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agent = Address::repeat_byte(6);
        let path = dir.path().to_path_buf();
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    (0..25)
                        .map(|_| {
                            Nonces::for_agent(&path, agent)
                                .next(1_700_000_000_000)
                                .unwrap()
                        })
                        .collect::<Vec<u64>>()
                })
            })
            .collect();
        let mut all: Vec<u64> = handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect();
        let issued = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), issued, "a nonce was issued twice");
    }

    #[test]
    fn a_nonce_record_that_cannot_be_read_refuses_rather_than_starting_over() {
        let dir = tempfile::tempdir().expect("tempdir");
        let agent = Address::repeat_byte(9);
        let nonces = Nonces::for_agent(dir.path(), agent);
        assert_eq!(nonces.next(5_000).unwrap(), 5_000);
        // A directory where the record should be is readable as neither absent nor
        // a number; starting over from the clock would reuse a nonce.
        std::fs::remove_file(&nonces.path).unwrap();
        std::fs::create_dir(&nonces.path).unwrap();
        let why = nonces
            .next(5_000)
            .expect_err("an unreadable record must refuse");
        assert!(why.contains("Nothing was sent."), "{why}");
    }

    /// Proves the pipe end to end, against the same verifier a pasted human
    /// signature goes through. Signing the digest as an EIP-191 text message
    /// instead of the EIP-712 digest produces well-formed bytes that Hyperliquid
    /// rejects, so this asserts both directions: ours recovers correctly, and it
    /// is not the wrong kind.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn what_this_kit_signs_recovers_as_the_operator_under_hyperliquids_own_verifier() {
        use std::str::FromStr as _;
        let key = alloy::signers::local::PrivateKeySigner::from_str(
            "0x1111111111111111111111111111111111111111111111111111111111111111",
        )
        .expect("test key");
        let operator = alloy::signers::Signer::address(&key);
        let dir = tempfile::tempdir().expect("tempdir");
        let nonces = Nonces::for_agent(dir.path(), operator);
        let action = AccountAction::SetLeverage {
            asset: 0,
            cross: true,
            leverage: 5,
        };

        let signed = sign_account_action(&action, &key, &nonces, 1_700_000_000_000)
            .await
            .expect("Orbit signs its own account change");
        assert_eq!(signed.nonce_ms, 1_700_000_000_000);
        assert_eq!(signed.action_type, "updateLeverage");

        // The body is what Hyperliquid receives, so the signature is read back
        // out of it rather than from a local variable.
        let signature = &signed.body["signature"];
        let hex = format!(
            "{}{}{:02x}",
            signature["r"].as_str().unwrap().trim_start_matches("0x"),
            signature["s"].as_str().unwrap().trim_start_matches("0x"),
            signature["v"].as_u64().unwrap()
        );
        assert_eq!(
            crate::hl_exchange::recover(&hex, signed.connection_id).expect("recovers"),
            operator,
            "Hyperliquid would attribute this action to a different wallet"
        );
        // ECDSA recovery yields some address for almost any well-formed 65 bytes,
        // so the claim is that reading these bytes as a text-message signature
        // does not produce the operator: they are an EIP-712 signature only.
        assert_ne!(
            crate::hl_exchange::recovers_as_personal_sign(&hex, signed.connection_id),
            Some(operator),
            "this is a text-message signature, which Hyperliquid does not accept"
        );
        assert_eq!(signed.body["vaultAddress"], serde_json::Value::Null);
        assert_eq!(signed.body["action"]["type"], "updateLeverage");
        assert_eq!(signed.body["nonce"], 1_700_000_000_000u64);

        // And the nonce moved, so the next action cannot reuse it.
        assert_eq!(nonces.next(1_700_000_000_000).unwrap(), 1_700_000_000_001);
    }

    /// The half of revoke Orbit can prove, including the direction its
    /// unreadable-file case fails in.
    #[test]
    fn a_stop_is_immediate_verifiable_and_reads_as_stopped_when_it_cannot_be_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let safe = Address::repeat_byte(2);
        let stop = LocalStop::for_safe(dir.path(), safe);
        assert!(!stop.engaged(), "nothing is stopped until someone says so");
        stop.engage().expect("the stop records and reads back");
        assert!(stop.engaged());
        // Another Safe is unaffected: this is per-Safe, not per-Orbit.
        assert!(!LocalStop::for_safe(dir.path(), Address::repeat_byte(3)).engaged());
        // It survives a restart.
        assert!(LocalStop::for_safe(dir.path(), safe).engaged());
        stop.release().expect("and it can be lifted");
        assert!(!stop.engaged());
        // Releasing twice is not an error: the end state is what was asked for.
        stop.release().expect("idempotent");
    }

    /// Issue 199: a removal's stop names its removal; any later engage replaces that cause, and
    /// a conditional lift leaves a stop with another cause on.
    #[test]
    fn a_removal_stop_names_its_removal_and_only_that_cause_lifts_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stop = LocalStop::for_safe(dir.path(), Address::repeat_byte(2));
        assert_eq!(stop.cause(), None);
        stop.engage_for_removal(7).expect("engaged");
        assert!(stop.engaged());
        assert_eq!(stop.cause().as_deref(), Some("removal:7"));
        // A person's stop on top of it: the removal no longer owns the stop.
        stop.engage().expect("engaged");
        assert_eq!(stop.cause().as_deref(), Some("stopped"));
        assert_eq!(stop.release_if_cause(&removal_cause(7)), Ok(false));
        assert!(
            stop.engaged(),
            "a manual stop is never lifted by the re-add"
        );
        // Another removal's cause doesn't lift this one's stop either.
        stop.release().expect("released");
        stop.engage_for_removal(8).expect("engaged");
        assert_eq!(stop.release_if_cause(&removal_cause(7)), Ok(false));
        assert!(stop.engaged());
        assert_eq!(stop.release_if_cause(&removal_cause(8)), Ok(true));
        assert!(!stop.engaged());
    }

    /// Issue 199: a stop already on for another reason when a removal executes keeps its cause, so
    /// the re-add that follows never lifts it. An earlier removal's stop is renamed to the new one.
    #[test]
    fn a_removal_keeps_an_earlier_stop_of_another_cause() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stop = LocalStop::for_safe(dir.path(), Address::repeat_byte(2));
        stop.engage().expect("engaged");
        stop.engage_for_removal(7).expect("engaged");
        assert_eq!(stop.cause().as_deref(), Some("stopped"));
        assert_eq!(stop.release_if_cause(&removal_cause(7)), Ok(false));
        assert!(
            stop.engaged(),
            "the person's stop stays on after the re-add"
        );

        stop.release().expect("released");
        stop.engage_for_removal(7).expect("engaged");
        stop.engage_for_removal(8).expect("engaged");
        assert_eq!(stop.cause().as_deref(), Some("removal:8"));

        // An alert's stop would go with its alert: the owner's removal takes it over.
        stop.release().expect("released");
        stop.engage_for_alert().expect("engaged");
        stop.engage_for_removal(8).expect("engaged");
        assert_eq!(stop.cause().as_deref(), Some("removal:8"));

        // A stop whose cause can't be read is kept too.
        stop.release().expect("released");
        crate::perms::write_private(&stop.path, &[0xff, 0xfe]).expect("written");
        stop.engage_for_removal(9).expect("engaged");
        assert_eq!(stop.cause(), None);
        assert!(stop.engaged());
    }

    /// Issue 199: a person's stop that arrives after the lift has checked the cause, but before it
    /// removes the file, waits for the lift and survives it.
    #[test]
    fn a_manual_stop_in_the_lifts_window_survives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let safe = Address::repeat_byte(2);
        let stop = LocalStop::for_safe(dir.path(), safe);
        stop.engage_for_removal(7).expect("engaged");
        let mut person = None;
        let lifted = stop
            .release_if_cause_with(&removal_cause(7), || {
                let state = dir.path().to_path_buf();
                person = Some(std::thread::spawn(move || {
                    LocalStop::for_safe(&state, safe).engage()
                }));
                // Without the lock the person's stop lands here and the removal below takes it.
                std::thread::sleep(std::time::Duration::from_millis(200));
            })
            .expect("lift");
        assert!(lifted, "the removal's own stop is lifted");
        person
            .expect("spawned")
            .join()
            .expect("joined")
            .expect("the person's stop is recorded");
        assert!(stop.engaged(), "the person's stop survives the lift");
        assert_eq!(stop.cause().as_deref(), Some("stopped"));
    }

    /// The registration check, and why it is not `eligible_signers`.
    #[test]
    fn the_kit_signs_only_while_the_owners_registration_of_its_key_stands() {
        use crate::reads::hypercore::ExtraAgent;
        let operator = Address::repeat_byte(3);
        let now = 1_700_000_000_000u64;
        let agent = |address, valid_until_ms| ExtraAgent {
            address,
            name: "dialectic-safe".into(),
            valid_until_ms,
            expiry_unreadable: false,
        };

        assert_eq!(
            operator_is_registered(&[agent(operator, None)], operator, now).unwrap(),
            "dialectic-safe"
        );
        assert!(operator_is_registered(&[agent(operator, Some(now + 1))], operator, now).is_ok());

        // Expired says so, and says what to do; it must not read as "never
        // registered".
        let expired = operator_is_registered(&[agent(operator, Some(now - 1))], operator, now)
            .expect_err("an expired registration is not a registration");
        assert!(expired.contains("expired"), "{expired}");

        // Somebody else's registration is not ours.
        let absent = operator_is_registered(&[agent(Address::repeat_byte(4), None)], operator, now)
            .expect_err("another wallet's registration must not authorise Orbit");
        assert!(absent.contains("not registered"), "{absent}");
        assert!(operator_is_registered(&[], operator, now).is_err());

        // An expiry that was reported and could not be read is not a licence to
        // sign forever. `as_u64()` answers None for a quoted number just as it
        // does for an absent field.
        let unreadable = ExtraAgent {
            address: operator,
            name: "dialectic-safe".into(),
            valid_until_ms: None,
            expiry_unreadable: true,
        };
        let why = operator_is_registered(&[unreadable], operator, now)
            .expect_err("an unreadable expiry must not authorise signing");
        assert!(why.contains("could not be read"), "{why}");
    }

    #[test]
    fn one_rule_decides_registered_expired_and_stopped() {
        use crate::reads::hypercore::ExtraAgent;
        let (owner, op, other) = (
            Address::repeat_byte(1),
            Address::repeat_byte(3),
            Address::repeat_byte(9),
        );
        let now = 1_700_000_000_000u64;
        let a = |address, until: Option<u64>, unreadable| ExtraAgent {
            address,
            name: "n".into(),
            valid_until_ms: until,
            expiry_unreadable: unreadable,
        };
        let st = |agents: &[ExtraAgent], stopped| {
            signer_view(agents, &[owner], Some(op), now).state(stopped)
        };
        assert_eq!(st(&[], false), "not_registered");
        assert_eq!(st(&[a(other, None, false)], false), "not_registered");
        assert_eq!(st(&[a(op, None, false)], false), "registered");
        assert_eq!(st(&[a(op, Some(now + 1), false)], false), "registered");
        assert_eq!(st(&[a(op, Some(now), false)], false), "expired");
        assert_eq!(st(&[a(op, None, true)], false), "expired");
        assert_eq!(st(&[a(op, None, false)], true), "stopped");
        assert_eq!(st(&[a(owner, None, false)], false), "registered");
        // An owner can still sign while Orbit's own signer is stopped.
        assert_eq!(
            st(&[a(owner, None, false), a(op, None, false)], true),
            "registered"
        );
        assert_eq!(st(&[a(op, Some(now - 1), false)], true), "expired");
    }
}

/// Guard 2 for protective actions. These are hand-built packs, so the check is
/// on the bytes and not on the types that normally produce them.
#[cfg(test)]
mod protective_scope_tests {
    use super::*;

    fn s(v: &str) -> Pack {
        Pack::Str(v.into())
    }
    fn order(r: Pack, t: Pack) -> Pack {
        Pack::Map(vec![
            ("a".into(), Pack::UInt(159)),
            ("b".into(), Pack::Bool(false)),
            ("p".into(), s("38")),
            ("s".into(), s("2.5")),
            ("r".into(), r),
            ("t".into(), t),
        ])
    }
    fn trigger(tpsl: &str) -> Pack {
        Pack::Map(vec![(
            "trigger".into(),
            Pack::Map(vec![
                ("isMarket".into(), Pack::Bool(false)),
                ("triggerPx".into(), s("38")),
                ("tpsl".into(), s(tpsl)),
            ]),
        )])
    }
    fn action(orders: Vec<Pack>, grouping: &str) -> Pack {
        Pack::Map(vec![
            ("type".into(), s("order")),
            ("orders".into(), Pack::Array(orders)),
            ("grouping".into(), s(grouping)),
        ])
    }

    #[test]
    fn a_well_formed_reduce_only_trigger_passes() {
        let ok = action(vec![order(Pack::Bool(true), trigger("sl"))], "positionTpsl");
        assert_eq!(protective_in_scope(&ok, &JustRead::default()), Ok("order"));
    }

    /// A client order id (`c`, last, `0x` and 32 lowercase hex digits) is allowed; anything else
    /// in its place is refused, and `r` must still be `true`.
    #[test]
    fn a_client_order_id_is_the_one_optional_field() {
        let with = |r: Pack, c: Pack| {
            let Pack::Map(mut fields) = order(r, trigger("sl")) else {
                unreachable!()
            };
            fields.push(("c".into(), c));
            action(vec![Pack::Map(fields)], "positionTpsl")
        };
        let id = crate::hl_exchange::cloid_text(0xabc);
        assert_eq!(id.len(), 34);
        assert_eq!(
            protective_in_scope(&with(Pack::Bool(true), s(&id)), &JustRead::default()),
            Ok("order")
        );
        for bad in [
            s("0xABC"),
            s(&id.to_uppercase()),
            Pack::UInt(1),
            s(&format!("{id}0")),
        ] {
            assert!(
                protective_in_scope(&with(Pack::Bool(true), bad), &JustRead::default()).is_err()
            );
        }
        assert!(
            protective_in_scope(&with(Pack::Bool(false), s(&id)), &JustRead::default()).is_err()
        );
    }

    /// `r:false`, no trigger, a resting limit, an unknown tpsl, an extra field (a
    /// builder fee is a payment), an unknown grouping, or orders on two markets or
    /// two sides: all refused, by name.
    #[test]
    fn anything_but_a_reduce_only_trigger_is_refused() {
        let limit = Pack::Map(vec![(
            "limit".into(),
            Pack::Map(vec![("tif".into(), s("Gtc"))]),
        )]);
        let both = Pack::Map(vec![
            (
                "trigger".into(),
                match trigger("sl") {
                    Pack::Map(v) => v[0].1.clone(),
                    _ => unreachable!(),
                },
            ),
            ("limit".into(), Pack::Map(vec![("tif".into(), s("Gtc"))])),
        ]);
        let mut extra_order_field = order(Pack::Bool(true), trigger("sl"));
        if let Pack::Map(f) = &mut extra_order_field {
            f.push(("x".into(), s("0x00000000000000000000000000000001")));
        }
        let mut other_market = order(Pack::Bool(true), trigger("tp"));
        if let Pack::Map(f) = &mut other_market {
            f[0].1 = Pack::UInt(0);
        }
        let mut other_side = order(Pack::Bool(true), trigger("tp"));
        if let Pack::Map(f) = &mut other_side {
            f[1].1 = Pack::Bool(true);
        }
        let mut builder = action(vec![order(Pack::Bool(true), trigger("sl"))], "na");
        if let Pack::Map(f) = &mut builder {
            f.push((
                "builder".into(),
                Pack::Map(vec![("b".into(), s("0xabc")), ("f".into(), Pack::UInt(10))]),
            ));
        }
        let cases: Vec<(&str, Pack)> = vec![
            (
                "r false",
                action(vec![order(Pack::Bool(false), trigger("sl"))], "na"),
            ),
            (
                "r missing-as-string",
                action(vec![order(s("true"), trigger("sl"))], "na"),
            ),
            (
                "no trigger (resting limit)",
                action(vec![order(Pack::Bool(true), limit)], "na"),
            ),
            (
                "trigger and limit",
                action(vec![order(Pack::Bool(true), both)], "na"),
            ),
            (
                "unknown tpsl",
                action(vec![order(Pack::Bool(true), trigger("entry"))], "na"),
            ),
            ("extra order field", action(vec![extra_order_field], "na")),
            (
                "normalTpsl grouping carries an entry",
                action(vec![order(Pack::Bool(true), trigger("sl"))], "normalTpsl"),
            ),
            ("no orders", action(vec![], "na")),
            (
                "two markets",
                action(
                    vec![order(Pack::Bool(true), trigger("sl")), other_market],
                    "na",
                ),
            ),
            (
                "two sides",
                action(
                    vec![order(Pack::Bool(true), trigger("sl")), other_side],
                    "na",
                ),
            ),
            ("builder fee", builder),
            (
                "orders not a list",
                Pack::Map(vec![
                    ("type".into(), s("order")),
                    ("orders".into(), s("x")),
                    ("grouping".into(), s("na")),
                ]),
            ),
        ];
        for (name, packed) in cases {
            let why = protective_in_scope(&packed, &JustRead::default()).expect_err(name);
            assert!(why.contains("Nothing was sent."), "{name}: {why}");
        }
        // And the key's other forbidden actions stay forbidden here too.
        for forbidden in [
            "usdSend",
            "withdraw3",
            "spotSend",
            "batchModify",
            "modify",
            "updateLeverage",
        ] {
            let packed = Pack::Map(vec![("type".into(), s(forbidden))]);
            assert!(
                protective_in_scope(&packed, &JustRead::default()).is_err(),
                "{forbidden}"
            );
        }
    }

    /// The scope check holds exact numbers and limit-trigger prices on its own.
    #[test]
    fn a_limit_trigger_whose_price_is_not_its_trigger_is_refused_in_scope() {
        let with = |p: &str, sz: &str, px: &str, market: bool| {
            action(
                vec![Pack::Map(vec![
                    ("a".into(), Pack::UInt(159)),
                    ("b".into(), Pack::Bool(false)),
                    ("p".into(), s(p)),
                    ("s".into(), s(sz)),
                    ("r".into(), Pack::Bool(true)),
                    (
                        "t".into(),
                        Pack::Map(vec![(
                            "trigger".into(),
                            Pack::Map(vec![
                                ("isMarket".into(), Pack::Bool(market)),
                                ("triggerPx".into(), s(px)),
                                ("tpsl".into(), s("sl")),
                            ]),
                        )]),
                    ),
                ])],
                "na",
            )
        };
        let read = JustRead::default();
        assert!(protective_in_scope(&with("38", "2.5", "38", false), &read).is_ok());
        assert!(
            protective_in_scope(&with("36.1", "2.5", "38", true), &read).is_ok(),
            "market: worst price differs"
        );
        let why = protective_in_scope(&with("30", "2.5", "38", false), &read).unwrap_err();
        assert!(why.contains("not its trigger price"), "{why}");
        for (p, sz, px) in [
            ("38.0", "2.5", "38.0"),
            ("38", "2.50", "38"),
            ("38", "2.5", "3.8e1"),
            ("-38", "2.5", "-38"),
            ("38", "0", "38"),
        ] {
            assert!(
                protective_in_scope(&with(p, sz, px, false), &read).is_err(),
                "{p} {sz} {px}"
            );
        }
    }

    /// A cancel names only order ids Orbit has just read as this account's
    /// reduce-only triggers; anything else could cancel a user's own order.
    #[test]
    fn a_cancel_must_name_only_just_read_protective_orders() {
        let cancel = |pairs: &[(u64, u64)]| {
            Pack::Map(vec![
                ("type".into(), s("cancel")),
                (
                    "cancels".into(),
                    Pack::Array(
                        pairs
                            .iter()
                            .map(|(a, o)| {
                                Pack::Map(vec![
                                    ("a".into(), Pack::UInt(*a)),
                                    ("o".into(), Pack::UInt(*o)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ])
        };
        let read = JustRead::from_rows([(159, 7), (159, 8)]);
        assert_eq!(
            protective_in_scope(&cancel(&[(159, 7), (159, 8)]), &read),
            Ok("cancel")
        );
        for (name, packed) in [
            ("unknown oid", cancel(&[(159, 9)])),
            ("right oid, wrong market", cancel(&[(0, 7)])),
            ("one good, one unknown", cancel(&[(159, 7), (159, 99)])),
            ("empty", cancel(&[])),
        ] {
            let why = protective_in_scope(&packed, &read).expect_err(name);
            assert!(why.contains("Nothing was sent."), "{name}: {why}");
        }
        // Nothing read, nothing cancellable.
        assert!(protective_in_scope(&cancel(&[(159, 7)]), &JustRead::default()).is_err());
    }

    /// Protective actions and account settings share one per-agent nonce record,
    /// so the same millisecond never repeats.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn protective_and_settings_actions_never_share_a_nonce() {
        use crate::hl_exchange::{
            PositionToGuard, ProtectiveAction, ProtectiveGrouping, ProtectiveOrder, WireDecimal,
        };
        use std::str::FromStr as _;
        let key = alloy::signers::local::PrivateKeySigner::from_str(
            "0x1111111111111111111111111111111111111111111111111111111111111111",
        )
        .unwrap();
        let operator = alloy::signers::Signer::address(&key);
        let dir = tempfile::tempdir().unwrap();
        let nonces = Nonces::for_agent(dir.path(), operator);
        let now = 1_700_000_000_000;
        let setting = sign_account_action(
            &AccountAction::SetLeverage {
                asset: 0,
                cross: true,
                leverage: 2,
            },
            &key,
            &nonces,
            now,
        )
        .await
        .unwrap();
        let position = PositionToGuard::from_signed_size(159, "2.5", 2).unwrap();
        let place = ProtectiveAction::Place {
            orders: vec![
                ProtectiveOrder::guarding(
                    &position,
                    crate::packages::ProtectiveKind::StopLoss,
                    WireDecimal::parse("38").unwrap(),
                    None,
                )
                .unwrap(),
            ],
            grouping: ProtectiveGrouping::PositionTpsl,
        };
        let a = sign_protective_action(&place, &JustRead::default(), &key, &nonces, now)
            .await
            .unwrap();
        let b = sign_protective_action(&place, &JustRead::default(), &key, &nonces, now)
            .await
            .unwrap();
        assert!(setting.nonce_ms < a.nonce_ms && a.nonce_ms < b.nonce_ms);
        assert_eq!(a.action_type, "order");
        assert_eq!(a.body["action"]["orders"][0]["r"], true);
        assert_eq!(
            crate::hl_exchange::recover(
                &format!(
                    "{}{}{:02x}",
                    a.body["signature"]["r"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("0x"),
                    a.body["signature"]["s"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("0x"),
                    a.body["signature"]["v"].as_u64().unwrap()
                ),
                a.connection_id
            )
            .unwrap(),
            operator
        );
        // A cancel for an order Orbit did not just read never reaches the signer.
        let stray = ProtectiveAction::Cancel {
            cancels: vec![crate::hl_exchange::CancelProtective { asset: 159, oid: 5 }],
        };
        assert!(
            sign_protective_action(&stray, &JustRead::default(), &key, &nonces, now)
                .await
                .is_err()
        );
    }
}
