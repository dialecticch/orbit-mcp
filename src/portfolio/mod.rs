//! Read-only portfolio reporting: the `get_portfolio` document, snapshot
//! assembly, and the background poller.
//!
//! The doc is designed to sit in an LLM context every loop — keep it small.
//! Serialize compact (`serde_json::to_string`), never pretty.

pub(crate) mod batched_reads;
pub mod chain_allocation;
pub mod confirmed_nav;
pub mod display_price;
pub mod exposure;
pub mod history_stale;
#[cfg(test)]
mod history_stale_tests;
mod holdings;
pub mod left_out;
#[cfg(test)]
mod owner_freshness_words_tests;
pub mod poller;
mod receipt_holdings;
pub mod signed;
pub mod sleeves;

pub use signed::Signed;

use std::{collections::BTreeMap, sync::Mutex};

use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::{
    chain::{
        RootProvider,
        module::{IERC20, IMakinaXModule, IOracleRegistry},
    },
    error::Error,
    indexer::{IndexerStore, SnapshotRow},
    instructions::{
        builder,
        library::{ActionKind, InstructionLibrary},
    },
    reads::balances,
    settings::MachineConfig,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortfolioDoc {
    pub machine: String,
    pub chain: String,
    pub as_of: String, // RFC3339 UTC
    pub block: u64,
    pub data_age_seconds: i64,
    pub nav: Nav,
    pub idle_balances: Vec<IdleBalance>,
    pub positions: Vec<PositionEntry>,
    pub guardrails: Guardrails,
    /// Compact policy context (write builds with the pipeline only): active
    /// mandate version, remaining budgets, staleness tier, pending count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<serde_json::Value>,
    /// Bridge sends that are neither credited nor refunded yet (the in-flight
    /// virtual balance). Rebuilt from the ops table on every read (see
    /// `in_flight_entries`).
    #[serde(default)]
    pub bridges_in_flight: Vec<InFlightBridge>,
    /// Per-`(protocol, chain)` deployment exposure, derived from `positions`, never
    /// stored. Disclosure only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exposure_groups: Vec<exposure::ExposureGroup>,
    /// Present while the Safe's past activity is stuck on a range every connection
    /// refused: which parts are live (balances, positions), which depend on the
    /// activity record and are stale, and how old it is ([`history_stale::doc_marker`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<serde_json::Value>,
    pub warnings: Vec<String>,
}

/// One pending cross-chain send, as reported in the portfolio doc. Sourced
/// from `operations` rows (kind="bridge", status="pending") — see
/// `in_flight_entries`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InFlightBridge {
    pub op_id: String,
    pub bridge: String,
    pub dest_chain: String,
    /// Destination chain id, carried alongside the name because the global roll-up
    /// matches it against each Safe's chain.
    #[serde(default)]
    pub dest_chain_id: u64,
    /// Input token address (source chain).
    pub token: String,
    pub amount_raw: String,
    /// "sent" | "timed_out" — the serde label of `BridgeState` (terminal
    /// states never appear here: a credited/refunded op is no longer
    /// in-flight).
    pub state: String,
    pub sent_unix: i64,
    /// This op's value in the SENDING Safe's accounting currency: the amount its
    /// NAV currently credits for funds not in the Safe. Populated on a live read and
    /// stored with the snapshot; `None` where no value was stored, which makes the
    /// global conservative NAV unverifiable (see `exposure::AtRiskOp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_raw: Option<Signed>,
    /// Whether this row's qualifying in-flight amount has a current value.
    /// Unconfirmed sends need no virtual credit; cached confirmed sends are
    /// unknown because cache reads do not reprice them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valuation_complete: Option<bool>,
    /// The settlement scan that is NOT running for this op, if any. It tells an
    /// untracked transfer apart from a tracked one, since both say `state: "sent"`.
    /// `None` means the scans are running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_gap: Option<crate::bridges::TrackingGap>,
    /// The funds were claimed at the destination and only the matching arrival is still being
    /// looked for. Internal: `exposure::roll_up` leaves such an op out of the cautious total.
    /// Not stored: an entry rebuilt from its JSON loses this and the limits would count the funds
    /// again. Build entries from the operation's record (`to_in_flight_entry`).
    #[serde(skip)]
    pub arrived: bool,
    /// Set when the sender's total no longer credits this op, because a reading of the Safe that
    /// received it holds the money. Internal and not stored, like `arrived`.
    #[serde(skip)]
    pub counted_there: Option<CountedThere>,
}

/// Where an arrived transfer is counted instead of at its sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountedThere {
    /// The receiving Safe's name.
    pub machine: String,
    /// Its readings from this block on hold the money.
    pub block: u64,
    /// What the sender's total credited before, at the sender's scale.
    pub value: Signed,
}

fn bridge_state_label(s: crate::bridges::BridgeState) -> String {
    use crate::bridges::BridgeState;
    match s {
        BridgeState::Sent => "sent",
        BridgeState::Received => "received",
        BridgeState::Credited => "credited",
        BridgeState::Refunded => "refunded",
        BridgeState::TimedOut => "timed_out",
        BridgeState::Failed => "failed",
    }
    .to_string()
}

/// The warning a document carries when the record of transfers on their way couldn't be read.
pub(crate) const TRANSFERS_UNREADABLE: &str = "Bridge ledger is unavailable. In-flight transfers and total NAV are unverified; other holdings remain visible.";

/// Pending `kind="bridge"` ops for `machine`, parsed. Short lock (dropped before
/// returning), never held across an await. Unparseable detail_json is skipped
/// from the list and reported as a warning. The money belongs to the wallet that sent it, whatever
/// name the row is under (`own_transfer`).
fn parsed_pending_bridges(
    store: &Mutex<IndexerStore>,
    machine: &str,
) -> (
    Vec<(String, crate::bridges::PendingBridge)>,
    Vec<String>,
    bool,
) {
    let own = |guard: &IndexerStore| -> crate::Result<Vec<crate::indexer::store::OperationRow>> {
        let mut own = Vec::new();
        for op in guard.pending_operations()? {
            if guard.own_transfer(&op, machine)? {
                own.push(op);
            }
        }
        Ok(own)
    };
    let ops = match store.lock().ok().and_then(|guard| own(&guard).ok()) {
        Some(ops) => ops,
        None => return (Vec::new(), vec![TRANSFERS_UNREADABLE.into()], false),
    };
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    for op in ops {
        match crate::bridges::recovery::classify(&op) {
            crate::bridges::recovery::BridgeRow::Canonical(p) => out.push((op.id, p)),
            // An interrupted send: reconcile rebuilds its record from the receipt; until
            // then the amount is not a confirmed transfer. A broadcast send whose record
            // is not written yet is in transit all the same: listed from its persisted
            // order, and credited once its receipt shows it left (`in_flight_credit`).
            crate::bridges::recovery::BridgeRow::Probe(probe) => {
                match crate::bridges::recovery::provisional_record(&op, &probe) {
                    Some(p) => out.push((op.id, p)),
                    None => warnings.push(format!(
                        "bridge op {} ({}) awaits its bridge record; excluded from in-flight NAV until the receipt is confirmed",
                        op.id, op.status
                    )),
                }
            }
            crate::bridges::recovery::BridgeRow::Unreadable(why) => warnings.push(format!(
                "bridge op {} detail unparseable ({why}); excluded from in-flight NAV",
                op.id
            )),
        }
    }
    let complete = warnings.is_empty();
    (out, warnings, complete)
}

/// Cache-path entry: no chain reads, so no `value_raw`.
fn to_in_flight_entry(op_id: String, p: &crate::bridges::PendingBridge) -> InFlightBridge {
    InFlightBridge {
        op_id,
        dest_chain_id: p.dest_chain_id,
        value_raw: None,
        valuation_complete: (p.sent_block.is_none() && p.deposit_id.is_none()
            || p.input_amount
                .parse::<U256>()
                .is_ok_and(|amount| amount.is_zero()))
        .then_some(true),
        bridge: p.bridge.clone(),
        dest_chain: p.dest_chain.clone(),
        token: p.input_token.clone(),
        amount_raw: p.input_amount.clone(),
        state: bridge_state_label(p.state),
        sent_unix: p.sent_unix,
        tracking_gap: p.tracking.clone(),
        arrived: crate::bridges::arrived_mint_unread(p),
        counted_there: None,
    }
}

/// The arrived ones among `parsed` whose money is in the latest reading of the Safe that received
/// it: that Safe's name and the block from which its readings hold it. Without such a reading the
/// sender goes on counting the transfer, so it never drops out of the total.
fn counted_at_destination(
    store: &Mutex<IndexerStore>,
    parsed: &[(String, crate::bridges::PendingBridge)],
) -> BTreeMap<String, (String, u64)> {
    let arrived: Vec<_> = parsed
        .iter()
        .filter(|(_, p)| crate::bridges::arrived_mint_unread(p))
        .filter_map(|(id, p)| {
            let block = crate::bridges::arrived_by_block(p)?;
            Some((
                id,
                p.dest_chain_id,
                p.recipient.parse::<Address>().ok()?,
                block,
            ))
        })
        .collect();
    if arrived.is_empty() {
        return BTreeMap::new();
    }
    let g = store.lock().unwrap();
    let readings: Vec<(SnapshotRow, SnapshotIdentity)> = g
        .snapshot_machines()
        .unwrap_or_default()
        .iter()
        .filter_map(|machine| {
            let row = g.latest_snapshot(machine).ok()??;
            let v: serde_json::Value = serde_json::from_str(&row.guardrails_json).ok()?;
            let identity = serde_json::from_value(v.get("snapshot_identity")?.clone()).ok()?;
            Some((row, identity))
        })
        .collect();
    arrived
        .into_iter()
        .filter_map(|(id, chain_id, safe, block)| {
            let (row, _) = readings.iter().find(|(row, identity)| {
                identity.safe == safe
                    && crate::chain::chain_id_for(&identity.chain) == Some(chain_id)
                    && row.block >= block
            })?;
            Some((id.clone(), (row.machine.clone(), block)))
        })
        .collect()
}

/// Takes the credit of `counted` transfers out of `entries` and returns their sum.
fn hand_over_counted(
    entries: &mut [InFlightBridge],
    counted: &BTreeMap<String, (String, u64)>,
) -> Signed {
    let mut handed_over = Signed::ZERO;
    for e in entries {
        let (Some((machine, block)), Some(value), Some(true)) =
            (counted.get(&e.op_id), e.value_raw, e.valuation_complete)
        else {
            continue;
        };
        handed_over = handed_over + value;
        e.value_raw = Some(Signed::ZERO);
        e.counted_there = Some(CountedThere {
            machine: machine.clone(),
            block: *block,
            value,
        });
    }
    handed_over
}

/// The value each in-flight op contributed to a live NAV, as stored with its
/// snapshot (`guardrails_json.in_flight_valuation`). An op whose valuation is
/// incomplete is left out, so a cached read of it stays unverifiable. So is one `held` in
/// the balances ([`in_flight_credit`]); those are stored beside it
/// (`guardrails_json.in_flight_in_balances`). A cached read gives them no credit while they
/// are in flight. Once one settles its funds may be here and at the destination, so with no
/// stored value NAV is unverifiable ([`settled_since_without_stored_value`]).
pub(crate) fn in_flight_valuation_json(
    entries: &[InFlightBridge],
    held: &std::collections::BTreeSet<String>,
) -> serde_json::Value {
    serde_json::json!(
        entries
            .iter()
            .filter(|b| b.valuation_complete == Some(true) && !held.contains(&b.op_id))
            .filter_map(|b| b
                .value_raw
                .map(|v| serde_json::json!({"op_id": b.op_id, "value_raw": v})))
            .collect::<Vec<_>>()
    )
}

/// The value of each transfer this reading left to the receiving Safe, stored beside
/// `in_flight_valuation` (`guardrails_json.in_flight_handed_over`). A cached read puts it back
/// while the receiver's latest reading doesn't hold the money.
fn handed_over_json(entries: &[InFlightBridge]) -> serde_json::Value {
    serde_json::json!(
        entries
            .iter()
            .filter_map(|b| b.counted_there.as_ref().map(
                |c| serde_json::json!({"op_id": b.op_id, "value_raw": c.value, "block": c.block})
            ))
            .collect::<Vec<_>>()
    )
}

/// The receiver's block noted with each transfer this reading handed over.
pub(crate) fn handed_over_blocks(guardrails_json: &str) -> BTreeMap<String, u64> {
    let v: serde_json::Value = serde_json::from_str(guardrails_json).unwrap_or_default();
    v.get("in_flight_handed_over")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| Some((e.get("op_id")?.as_str()?.into(), e.get("block")?.as_u64()?)))
        .collect()
}

/// The ops the live read listed but could not value, stored beside
/// `in_flight_valuation` (`guardrails_json.in_flight_unvalued`). A cached read keeps
/// them unverifiable even when their send time is later than the snapshot.
pub(crate) fn in_flight_unvalued_json(entries: &[InFlightBridge]) -> serde_json::Value {
    serde_json::json!(
        entries
            .iter()
            .filter(|b| b.valuation_complete != Some(true) || b.value_raw.is_none())
            .map(|b| b.op_id.clone())
            .collect::<Vec<_>>()
    )
}

/// The op ids a live refresh listed as in flight but could not value.
pub(crate) fn stored_unvalued_ops(guardrails_json: &str) -> std::collections::BTreeSet<String> {
    stored_op_ids(guardrails_json, "in_flight_unvalued")
}

fn stored_op_ids(guardrails_json: &str, key: &str) -> std::collections::BTreeSet<String> {
    serde_json::from_str::<serde_json::Value>(guardrails_json)
        .ok()
        .and_then(|v| {
            v.get(key)?.as_array().map(|a| {
                a.iter()
                    .filter_map(|id| id.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// The in-flight record a snapshot carries is present but cannot be read. Falling
/// back to the older reading could keep the credit of an op that has since landed,
/// so the caller reports NAV as unverifiable instead.
pub(crate) fn stored_in_flight_unreadable(guardrails_json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(guardrails_json) else {
        return false; // the guardrails failure is reported on its own
    };
    let valuation_bad = v.get("in_flight_valuation").is_some()
        && stored_in_flight_values(guardrails_json).is_none();
    let unvalued_bad = v.get("in_flight_unvalued").is_some_and(|u| {
        u.as_array()
            .is_none_or(|a| a.iter().any(|id| !id.is_string()))
    });
    valuation_bad || unvalued_bad
}

/// A transfer `machine`'s wallet sent (`own_transfer`) left flight (any closed status) after the snapshot,
/// and the snapshot stored no value for it, so it cannot be counted exactly once.
/// An unreadable ledger or sender answers `true`.
fn settled_since_without_stored_value(
    store: &Mutex<IndexerStore>,
    machine: &str,
    since_unix: i64,
    stored: Option<&BTreeMap<String, Signed>>,
) -> bool {
    let store = store.lock().unwrap();
    let ops = match store.operations_of_kind("bridge") {
        Ok(ops) => ops,
        Err(_) => return true,
    };
    ops.iter().any(|op| {
        op.updated_unix > since_unix
            && !crate::reliability::is_resolvable(&op.status)
            && !stored.is_some_and(|m| m.contains_key(&op.id))
            && store.own_transfer(op, machine).unwrap_or(true)
    })
}

/// The per-op in-flight values a live refresh stored with its snapshot; `None`
/// for older snapshots or an unreadable entry.
pub(crate) fn stored_in_flight_values(guardrails_json: &str) -> Option<BTreeMap<String, Signed>> {
    stored_op_values(guardrails_json, "in_flight_valuation")
}

pub(crate) fn stored_op_values(
    guardrails_json: &str,
    key: &str,
) -> Option<BTreeMap<String, Signed>> {
    let v: serde_json::Value = serde_json::from_str(guardrails_json).ok()?;
    let mut out = BTreeMap::new();
    for e in v.get(key)?.as_array()? {
        out.insert(
            e.get("op_id")?.as_str()?.to_string(),
            serde_json::from_value(e.get("value_raw")?.clone()).ok()?,
        );
    }
    Some(out)
}

/// Value the CURRENT in-flight list from what the snapshot stored, and return the
/// credit the stored NAV still carries for ops no longer in flight. An op sent
/// after the snapshot needs no credit: its funds are still in the snapshot's balances.
pub(crate) fn apply_stored_in_flight(
    entries: &mut [InFlightBridge],
    stored: Option<&BTreeMap<String, Signed>>,
    snapshot_unix: i64,
) -> Signed {
    let Some(stored) = stored else {
        return Signed::ZERO;
    };
    for e in entries.iter_mut() {
        if let Some(v) = stored.get(&e.op_id) {
            e.value_raw = Some(*v);
            e.valuation_complete = Some(true);
        } else if e.sent_unix > snapshot_unix {
            e.value_raw = Some(Signed::ZERO);
            e.valuation_complete = Some(true);
        }
    }
    let current: std::collections::BTreeSet<&str> =
        entries.iter().map(|e| e.op_id.as_str()).collect();
    Signed::sum(
        stored
            .iter()
            .filter(|(id, _)| !current.contains(id.as_str()))
            .map(|(_, v)| *v),
    )
}

/// Whether a transfer has landed for `machine` since `since_unix`, credited into
/// its network or refunded to it as the sender; the snapshot then misses those
/// funds, so the next read must be live. Times are whole seconds, and the same second counts:
/// one reading too many at most. Ops-table only; an unreadable row counts as nothing.
pub(crate) fn transfer_landed_since(
    store: &Mutex<IndexerStore>,
    machine: &str,
    chain: &str,
    since_unix: i64,
) -> bool {
    use crate::bridges::BridgeState;
    let chain_id = crate::chain::chain_id_for(chain);
    let store = store.lock().unwrap();
    let ops = match store.operations_of_kind("bridge") {
        Ok(ops) => ops,
        // An unreadable ledger or row could be hiding a landing: re-read.
        Err(_) => return true,
    };
    // A sender that can't be looked up is treated as a row that can't be read.
    let own = |op: &crate::indexer::store::OperationRow| {
        store
            .own_transfer(op, machine)
            .unwrap_or(!crate::reliability::is_resolvable(&op.status))
    };
    ops.iter()
        .filter(|op| op.updated_unix >= since_unix)
        .any(
            |op| match serde_json::from_str::<crate::bridges::PendingBridge>(&op.detail_json) {
                Ok(p) => match p.state {
                    // Landed here, or this Safe's own send left after the reading and has settled.
                    BridgeState::Credited => {
                        chain_id.is_some_and(|id| id == p.dest_chain_id)
                            || (p.sent_unix >= since_unix && own(op))
                    }
                    BridgeState::Refunded => own(op),
                    // This Safe's own send recorded after the reading: the saved balances may still hold what left.
                    _ => p.sent_unix >= since_unix && own(op),
                },
                Err(_) => !crate::reliability::is_resolvable(&op.status),
            },
        )
}

/// Whether `row` carries the time its reading began. Earlier versions stamped the end, and
/// saved no list of sends still in the balances.
#[cfg(feature = "write")]
pub(crate) fn dated_at_start(row: &SnapshotRow) -> bool {
    serde_json::from_str::<serde_json::Value>(&row.guardrails_json)
        .is_ok_and(|g| g.get("in_flight_in_balances").is_some_and(|v| v.is_array()))
}

/// Whether a new reading of `row`'s Safe would count a transfer that `row` can't: one that
/// landed here or left after it ([`transfer_landed_since`]), one that settled without a stored
/// value, or one `row` left out as still in its balances whose block is known by now: mined
/// since, or before `row` without a proof at the time. An unmined send asks for nothing.
pub(crate) fn reading_misses_a_transfer(
    store: &Mutex<IndexerStore>,
    row: &SnapshotRow,
    chain: &str,
) -> bool {
    if transfer_landed_since(store, &row.machine, chain, row.ts_unix)
        || settled_since_without_stored_value(
            store,
            &row.machine,
            row.ts_unix,
            stored_in_flight_values(&row.guardrails_json).as_ref(),
        )
    {
        return true;
    }
    let held = stored_op_ids(&row.guardrails_json, "in_flight_in_balances");
    !held.is_empty()
        && parsed_pending_bridges(store, &row.machine)
            .0
            .iter()
            .any(|(id, p)| held.contains(id) && p.sent_block.is_some())
}

/// Rebuild the `bridges_in_flight` doc entries from the ops table only (no chain
/// reads, no pricing), for `in_flight_credit` and for `doc_from_snapshot` when
/// serving a cached snapshot, which therefore shows the current in-flight list.
pub fn in_flight_entries(
    store: &Mutex<IndexerStore>,
    machine: &str,
) -> (Vec<InFlightBridge>, Vec<String>, bool) {
    let (parsed, warnings, complete) = parsed_pending_bridges(store, machine);
    let entries = parsed
        .iter()
        .filter(|(_, p)| !p.state.is_terminal())
        .map(|(id, p)| to_in_flight_entry(id.clone(), p))
        .collect();
    (entries, warnings, complete)
}

/// In-flight virtual NAV credit: sum of pending (non-terminal) bridge sends,
/// per input token, priced exactly like the idle-balance loop in
/// `refresh_snapshot` (identity when `token == acct_ccy`; otherwise
/// `IOracleRegistry.getPrice`/`getReferencePrice`, decimals via `IERC20`
/// refusing an unknown scale). An unpriceable in-flight token is NEVER silently
/// dropped: it still appears in the returned entries list, and a warning
/// names the token + amount so the operator sees what NAV is missing.
///
/// `at` is the block the balances were read at. A send mined after it is still in
/// those balances, so it gets no credit; prices and decimals are read there too.
/// The last value names the sends that got none for that reason, or because nothing proves
/// yet that they left: the balances may still hold them.
pub async fn in_flight_credit(
    store: &Mutex<IndexerStore>,
    machine: &str,
    provider: &RootProvider,
    module: Address,
    acct_ccy: Address,
    at: u64,
) -> (
    U256,
    Vec<InFlightBridge>,
    Vec<String>,
    bool,
    std::collections::BTreeSet<String>,
) {
    let (mut parsed, mut warnings, complete) = parsed_pending_bridges(store, machine);
    // A send with its hash but no block yet (just broadcast) is confirmed from its
    // own receipt on this chain: mined and successful means the money has left the Safe.
    for (_, p) in parsed.iter_mut() {
        if p.sent_block.is_some() || p.deposit_id.is_some() {
            continue;
        }
        let Some(hash) = p
            .source_tx
            .as_deref()
            .and_then(|h| h.parse::<alloy::primitives::B256>().ok())
        else {
            continue;
        };
        if let Ok(Some(receipt)) = provider.get_transaction_receipt(hash).await
            && receipt.status()
            && let Some(block) = receipt.block_number
        {
            p.sent_block = Some(block);
        }
    }

    // A send with neither `sent_block` nor `deposit_id` has no proof it ever left the
    // Safe (the resolver has not recovered the correlation id or mined block yet).
    // Excluded from the NAV credit, still listed in `bridges_in_flight`, with a
    // warning naming the op; `bridges::resolve` backfills both fields from the receipt.
    let credited: Vec<(String, crate::bridges::PendingBridge)> = parsed
        .iter()
        .filter(|(id, p)| {
            if p.sent_block.is_none() && p.deposit_id.is_none() {
                warnings.push(format!(
                    "bridge op {id} send not yet confirmed on-chain; excluded from NAV"
                ));
                false
            } else if crate::bridges::found_later_may_have_arrived(id, p) {
                warnings.push(format!(
                    "bridge op {id} was found later and may have arrived already; excluded from NAV until the destination says it has not"
                ));
                false
            } else {
                // Mined after the reading's block: the balances still hold the amount.
                p.sent_block.is_none_or(|sent| sent <= at)
            }
        })
        .cloned()
        .collect();
    let details: Vec<crate::bridges::PendingBridge> =
        credited.iter().map(|(_, p)| p.clone()).collect();
    let (raw_by_token, unreadable_rows) = crate::bridges::in_flight_raw_by_token(&details);
    // A corrupt pending-bridge row cannot be counted, and it must not be
    // ZEROED silently either: the NAV's in-flight credit becomes a FLOOR the
    // moment a row is unreadable, and the warning says which row and why.
    warnings.extend(unreadable_rows);

    // Price each distinct token ONCE, keep the factor, then apply it to both
    // the total and each op. The roll-up needs the per-op figure (the global sum has
    // to know exactly how much of a safe's NAV is funds that are not in the
    // Safe) and re-reading the oracle per op to get it would be pure waste.
    let oracle = IOracleRegistry::new(module, provider);
    let mut factor: BTreeMap<Address, Option<(U256, u8)>> = BTreeMap::new();
    let mut credit = U256::ZERO;
    for (token, amt) in raw_by_token {
        if amt.is_zero() {
            continue;
        }
        if token == acct_ccy {
            factor.insert(token, Some((U256::from(1u64), 0)));
            credit += amt;
            continue;
        }
        // A guessed scale is a 10^12 error on a 6-dp token. An unreadable scale means
        // the token is unpriced, never priced at 18.
        let decimals = match IERC20::new(token, provider)
            .decimals()
            .block(at.into())
            .call()
            .await
        {
            Ok(d) => d,
            Err(e) => {
                factor.insert(token, None);
                tracing::warn!(?token, error = %e, "decimals() unreadable — token left unpriced");
                warnings.push(format!(
                    "in-flight bridge token {token:?} (amount raw {amt}) excluded from NAV: its decimals could not be read"
                ));
                continue;
            }
        };
        let priced = if acct_ccy == Address::ZERO {
            oracle
                .getReferencePrice(token)
                .block(at.into())
                .call()
                .await
        } else {
            oracle
                .getPrice(token, acct_ccy)
                .block(at.into())
                .call()
                .await
        };
        match priced {
            Ok(price) => {
                factor.insert(token, Some((price, decimals)));
                credit += amt * price / U256::from(10u64).pow(U256::from(decimals));
            }
            Err(error) => {
                let issue = PricingIssue::from_error(&error);
                factor.insert(token, None);
                warnings.push(format!(
                    "in-flight bridge token {:?} (amount raw {}) excluded from NAV: price unavailable ({}): {}",
                    token, amt, issue.code, issue.reason
                ));
            }
        }
    }

    // `value_raw` answers exactly one question: how much is THIS safe's NAV
    // crediting for this op right now. So an op excluded above (no send proof)
    // and an op whose token could not be priced both get a measured ZERO —
    // NAV really is crediting nothing for them — rather than `None`. `None` is
    // reserved for "nobody priced this", which on this path never happens and
    // on the cache path always does.
    let credited_ids: std::collections::BTreeSet<&str> =
        credited.iter().map(|(id, _)| id.as_str()).collect();
    let held = parsed
        .iter()
        .filter(|(id, p)| !p.state.is_terminal() && !credited_ids.contains(id.as_str()))
        .map(|(id, _)| id.clone())
        .collect();
    let mut entries: Vec<InFlightBridge> = parsed
        .iter()
        .filter(|(_, p)| !p.state.is_terminal())
        .map(|(id, p)| {
            let mut e = to_in_flight_entry(id.clone(), p);
            e.valuation_complete = Some(
                !credited_ids.contains(id.as_str())
                    || p.input_amount.parse::<U256>().is_ok_and(|amount| {
                        amount.is_zero()
                            || p.input_token
                                .parse::<Address>()
                                .ok()
                                .and_then(|token| factor.get(&token))
                                .is_some_and(Option::is_some)
                    }),
            );
            e.value_raw = Some(Signed::credit(
                match (
                    credited_ids.contains(id.as_str()),
                    p.input_token.parse::<Address>(),
                ) {
                    (true, Ok(token)) => match (factor.get(&token), p.input_amount.parse::<U256>())
                    {
                        // Both the price factor and the amount must be readable; an unparseable amount
                        // would value the in-flight leg at zero and understate NAV.
                        (Some(Some((price, decimals))), Ok(amt)) => {
                            amt * price / U256::from(10u64).pow(U256::from(*decimals))
                        }
                        _ => U256::ZERO,
                    },
                    _ => U256::ZERO,
                },
            ));
            e
        })
        .collect();

    // Only what is credited here can be handed over; a held one is still in the balances.
    let mut counted = counted_at_destination(store, &parsed);
    counted.retain(|id, _| credited_ids.contains(id.as_str()));
    let handed_over = hand_over_counted(&mut entries, &counted);
    let credit = credit.saturating_sub(handed_over.abs());

    (credit, entries, warnings, complete, held)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Nav {
    pub amount: String,
    pub currency: String,
    /// The accounting currency's decimals: the scale `amount` was rendered at and the
    /// one any raw figure in this doc is denominated in. `None` only on a doc rebuilt
    /// from an old snapshot row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
}

/// A pricing failure does not erase the observed holding or authorize execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PricingIssue {
    pub code: String,
    pub reason: String,
}
impl PricingIssue {
    fn from_error(error: &alloy::contract::Error) -> Self {
        Self::from_decoded(crate::chain::taxonomy::decode_contract_error(error))
    }
    fn from_decoded(decoded: crate::chain::taxonomy::DecodedError) -> Self {
        let code = match decoded.code.as_str() {
            "price_feed_route_not_registered" => "missing_route",
            "price_feed_stale" => "stale_oracle",
            "rpc_error" => "rpc_error",
            _ => "pricing_error",
        };
        Self {
            code: code.into(),
            reason: crate::redact::url(&decoded.explanation),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SnapshotIdentity {
    chain: String,
    safe: Address,
    module: Address,
    currency: Address,
}
/// A cached currency basis is usable only for the exact recorded Safe/module/block.
pub(crate) fn snapshot_currency(
    row: &SnapshotRow,
    cfg: &MachineConfig,
    block: u64,
) -> Option<Address> {
    if row.block != block {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&row.guardrails_json).ok()?;
    let identity: SnapshotIdentity =
        serde_json::from_value(value.get("snapshot_identity")?.clone()).ok()?;
    (identity.chain == cfg.chain && identity.safe == cfg.safe && identity.module == cfg.module)
        .then_some(identity.currency)
}

/// Compact idle-balance line in the portfolio doc. `token` is the symbol when
/// known, else the 0x address.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdleBalance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indicative_value: Option<display_price::IndicativeValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_issue: Option<PricingIssue>,
    pub token: String,
    pub amount: String,
    /// Token identity, independent of its potentially shared display symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Unsigned value in this snapshot's NAV currency. Missing means unpriced
    /// or an older snapshot; a measured zero is explicitly Some("0...").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Present only when `amount` was humanized using known token decimals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_unit: Option<String>,
    /// "rootfile" | "feed_only" | "both" | "discovered" — whether instructions exist for this
    /// token, swap-to-accounting-currency is its only available action, or the
    /// caller asked get_portfolio to probe an extra address.
    #[serde(default = "default_registered_in")]
    pub registered_in: String,
}

/// Full balance row persisted in `balances_json` and served by `get_balances`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredBalance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_display_price: Option<display_price::VerifiedPrice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indicative_value: Option<display_price::IndicativeValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_issue: Option<PricingIssue>,
    pub address: String,
    pub symbol: Option<String>,
    pub decimals: Option<u8>,
    pub raw: String,    // u256 decimal string
    pub amount: String, // humanized by `decimals` (raw if decimals unknown)
    /// Measured in the associated snapshot's NAV currency and scale. Persist
    /// the exact contribution used for NAV so cache reads never reprice it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// "rootfile" | "feed_only" | "both" | "discovered" (see IdleBalance).
    #[serde(default = "default_registered_in")]
    pub registered_in: String,
}

impl StoredBalance {
    fn idle_balance(&self) -> IdleBalance {
        let token = self.symbol.clone().unwrap_or_else(|| self.address.clone());
        IdleBalance {
            indicative_value: self.indicative_value.clone().map(|mut v| {
                v.age_seconds = Utc::now().timestamp().saturating_sub(v.price.observed_unix);
                v
            }),
            pricing_issue: self.pricing_issue.clone(),
            token: token.clone(),
            amount: self.amount.clone(),
            address: Some(self.address.clone()),
            value: self.value.clone(),
            quantity_unit: self.decimals.map(|_| token),
            registered_in: self.registered_in.clone(),
        }
    }
}

/// Pre-provenance snapshot rows scanned rootfile tokens only.
fn default_registered_in() -> String {
    "rootfile".to_string()
}

/// Optional display facts. Absent fields are unsupported/unmeasured, never
/// inferred from names, protocol-wide exposure or a residual NAV amount.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HoldingEvidence {
    pub state: String,
    pub source: String,
    pub block: u64,
}
impl HoldingEvidence {
    pub fn observed(nonzero: bool, source: &str, block: u64) -> Self {
        Self {
            state: if nonzero { "nonzero" } else { "zero" }.into(),
            source: source.into(),
            block,
        }
    }
    pub fn unknown(source: &str, block: u64) -> Self {
        Self {
            state: "unknown".into(),
            source: source.into(),
            block,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PositionDisplay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_display_price: Option<display_price::VerifiedPrice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indicative_value: Option<display_price::IndicativeValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_issue: Option<PricingIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holding_evidence: Option<HoldingEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holding_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_label: Option<String>,
    /// A request-then-collect exit the position's package declares
    /// (`async_actions`): its state, the owner's sentence, and, only when ready, the
    /// agent's instruction. Absent: the package declares none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collect: Option<crate::pending_collect::CollectStatus>,
    /// The installed packages that govern this position, from the provenance map.
    /// Empty when none does. Filled at read time, never stored.
    #[serde(default)]
    pub package_ids: Vec<String>,
}

/// Fill every position row's `package_ids` from the machine's provenance map
/// (sorted, deduplicated). No provenance: every list is empty.
pub fn attach_package_ids(
    doc: &mut PortfolioDoc,
    provenance: Option<&crate::packages::provenance::MachineProvenance>,
) {
    for p in doc.positions.iter_mut() {
        let mut ids: Vec<String> = provenance
            .map(|prov| {
                prov.governors_of(&p.position_id)
                    .iter()
                    .map(|g| g.package_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids.dedup();
        p.display.package_ids = ids;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionEntry {
    #[serde(flatten)]
    pub display: PositionDisplay,
    pub position_id: String,
    pub label: String, // accounting action qualified name, e.g. "aave_v3.account.USDC"
    pub description: String, // rootfile instruction description when present
    pub value: String, // humanized; accounting currency unless `unit` is set
    /// Set when the value could not be priced into the accounting currency and
    /// is reported in token units instead (e.g. "aEthUSDC").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// How the value was produced — an agent must never have to infer this:
    /// "accounting_instruction" = eth_call accountForPositionBatch (canonical),
    /// "receipt_token_balance"  = tracked_positions balanceOf, priced via oracle,
    /// "unpriced"               = tracked_positions balanceOf, token units only.
    #[serde(default = "default_valuation_source")]
    pub valuation_source: String,
    pub is_debt: bool,
    pub group_id: String,
    pub last_accounted_block: u64,
    /// SIGNED exposure contribution in accounting-currency raw units: credit
    /// positive, debt negative. `value` keeps its meaning (unsigned humanized magnitude).
    ///
    /// `None` = no accounting-currency value at all (an unpriced tracked position);
    /// it is not zero, and a group containing one is `unverifiable`. The sign comes
    /// from `is_debt`, which the accounting layer sets from the instruction's `isDebt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure_raw: Option<Signed>,
    /// Protocol/venue that owns this position (`aavev3`, `morpho`), from the rootfile
    /// action's own `protocol` field.
    ///
    /// `None` when no rootfile action declares this position id. Never inferred from
    /// the label or token symbol: a guessed venue would merge two deployments into
    /// one netting group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

pub const VALUATION_ACCOUNTING: &str = "accounting_instruction";
pub const VALUATION_RECEIPT_TOKEN: &str = "receipt_token_balance";
pub const VALUATION_UNPRICED: &str = "unpriced";

/// Only hit when deserializing snapshot rows written before this field existed.
fn default_valuation_source() -> String {
    "unknown".to_string()
}

/// Tri-state root comparison. An RPC failure must never masquerade as a
/// possible security mismatch: `true`/`false` are only reported when the
/// on-chain root was actually read; otherwise the value is the string
/// `"unverifiable"` and the RPC error goes into `warnings`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum RootMatch {
    Known(bool),
    Unverifiable(String),
}

impl RootMatch {
    pub fn unverifiable() -> Self {
        Self::Unverifiable("unverifiable".into())
    }
    pub fn is_true(&self) -> bool {
        matches!(self, RootMatch::Known(true))
    }
}

/// What the live root is, relative to Orbit's copy. `root_matches_local_rootfile`
/// only says whether the local rootfile equals the on-chain root, which is not a
/// verdict on the Safe; these are the states a reader needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootState {
    /// The live root is the one Orbit has loaded. Nothing to say.
    Matched,
    /// The live root is one Orbit prepared, but its configured rootfile
    /// pins an older one: the Safe is right and Orbit's copy is behind.
    StaleLocalPin,
    /// The live root is neither the pin nor anything Orbit prepared.
    UnknownRoot,
    /// Nothing is configured on either side. Not the same as agreement.
    NotConfigured,
    /// The chain could not be read. Never reported as a mismatch.
    Unreadable,
}

/// Prefix for a note that belongs behind a technical disclosure rather than in
/// front of a person reading a portfolio. Hex values, provider errors and library
/// internals carry it; every surface that renders warnings splits on it.
pub const TECHNICAL_NOTE: &str = "technical: ";

/// The one sentence for a portfolio served from the last saved snapshot because
/// the network could not be read. It has a time and a next step, and no provider
/// text (an endpoint URL can carry an access key); the provider error goes to the log, redacted.
pub fn saved_balances_warning(snapshot_unix: i64) -> String {
    let when = chrono::DateTime::from_timestamp(snapshot_unix, 0)
        .map(|d| format!(" from {}", d.format("%-d %b %Y, %H:%M UTC")))
        .unwrap_or_default();
    format!(
        "Showing your last saved balances{when}. We couldn't reach the network just now. Refresh to try again."
    )
}

/// Why the last live read of each Safe failed in this process, in plain words
/// with no endpoint, so a policy refusal that leaves a stale Safe out of the total names it.
static LAST_REFRESH_FAILURE: std::sync::LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Remember why a live read of `machine` failed (plain words, no endpoint).
pub fn note_refresh_failure(machine: &str, plain: String) {
    if let Ok(mut m) = LAST_REFRESH_FAILURE.lock() {
        m.insert(machine.to_string(), plain);
    }
}

/// A live read of `machine` succeeded: forget the last failure.
pub fn clear_refresh_failure(machine: &str) {
    if let Ok(mut m) = LAST_REFRESH_FAILURE.lock() {
        m.remove(machine);
    }
}

/// Why the last live read of `machine` failed, when this process knows.
pub fn last_refresh_failure(machine: &str) -> Option<String> {
    LAST_REFRESH_FAILURE
        .lock()
        .ok()
        .and_then(|m| m.get(machine).cloned())
}

/// A failed live read in plain words: a clause that completes "because …".
/// Never provider text: an endpoint URL can carry an access key, and agents
/// relay these sentences.
pub fn refresh_failure_words(e: &crate::Error) -> String {
    let text = e.to_string();
    if own_store_failed(e) {
        "its balances couldn't be read".into()
    } else if text.contains(INVENTORY_SYNC_FAILED) {
        "its network connection couldn't read the Safe's past activity".into()
    } else if text.contains("took longer than") {
        "reading it took too long".into()
    } else if [
        "chain identity",
        "another chain",
        "get_block_number",
        "error sending request",
        "connection refused",
        "connect",
        "timed out",
        "dns",
    ]
    .iter()
    .any(|n| text.to_ascii_lowercase().contains(n))
    {
        "its network connection couldn't be reached".into()
    } else {
        // A valuation or decoding failure is not a connection problem; say only what is known.
        "its balances couldn't be read".into()
    }
}

/// How far a Safe's past-activity catch-up got, `(caught_up_to, head)`, while it is
/// not finished. Read from what the sync saves after every chunk
/// (`event_sync::sync_machine`), so it holds across runs and processes.
pub fn catch_up_progress(store: &Mutex<IndexerStore>, machine: &str) -> Option<(u64, u64)> {
    let g = store.lock().ok()?;
    let at = g.checkpoint(machine).ok()??;
    let head = crate::indexer::event_sync::last_seen_head(&g, machine)?;
    (at < head).then_some((at, head))
}

/// Like [`catch_up_progress`], but only when the last sync answered at least one
/// chunk (its checkpoint passed the first block it asked for); a sync that moved
/// nothing is not "catching up".
pub fn catch_up_progress_this_run(
    store: &Mutex<IndexerStore>,
    machine: &str,
) -> Option<(u64, u64)> {
    let (at, head) = catch_up_progress(store, machine)?;
    let start = {
        let g = store.lock().ok()?;
        crate::indexer::event_sync::last_sync_start(&g, machine)?
    };
    (at >= start).then_some((at, head))
}

/// Whether the event sync failed on Orbit's own store, which says nothing about the network.
fn own_store_failed(e: &crate::Error) -> bool {
    matches!(e, Error::Internal(_)) && e.to_string().contains(INVENTORY_SYNC_FAILED)
}

/// What a fresh portfolio read that failed says. `progress` is
/// [`catch_up_progress_this_run`], used only when the failure was the catch-up
/// itself or the time limit. `saved_unix` is the saved reading, when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreshReadFailure {
    /// Saved balances are served with this warning, in owner words, and a technical
    /// note for the agent beside it when it has a step the owner can't take.
    Warn(String, Option<String>),
    /// Nothing is saved: the read fails with this sentence.
    Fail(String),
}

pub fn fresh_read_failure(
    machine: &str,
    error: &crate::Error,
    progress: Option<(u64, u64)>,
    saved_unix: Option<i64>,
) -> FreshReadFailure {
    let text = error.to_string();
    if own_store_failed(error) {
        return match saved_unix {
            Some(ts) => FreshReadFailure::Warn(
                format!(
                    "{} They couldn't be refreshed just now. Refresh to try again.",
                    saved_balances_from(ts)
                ),
                Some(format!("{TECHNICAL_NOTE}{}", crate::redact::no_urls(&text))),
            ),
            None => FreshReadFailure::Fail(format!(
                "The balances of `{machine}` couldn't be read, and none are saved yet. Refresh to try again."
            )),
        };
    }
    let past_activity = text.contains(INVENTORY_SYNC_FAILED);
    let progress = progress.filter(|_| past_activity || text.contains("took longer than"));
    match (saved_unix, progress) {
        (None, Some((at, head))) => FreshReadFailure::Fail(format!(
            "{} No balances are saved for `{machine}` yet. ({})",
            catch_up_words(at, head),
            catch_up_note(at, head)
        )),
        (None, None) => FreshReadFailure::Fail(format!(
            "We couldn't reach the network to read `{machine}`, and there are no saved balances yet. Refresh to try again."
        )),
        (Some(ts), Some((at, head))) => FreshReadFailure::Warn(
            format!("{} {}", saved_balances_from(ts), catch_up_words(at, head)),
            Some(catch_up_note(at, head)),
        ),
        (Some(ts), None) if past_activity => FreshReadFailure::Warn(
            past_activity_unreadable_warning(ts),
            Some(PAST_ACTIVITY_AGENT_NOTE.to_string()),
        ),
        (Some(ts), None) => FreshReadFailure::Warn(saved_balances_warning(ts), None),
    }
}

/// The owner's sentence for a fresh read that ran out of time (or stopped) part way
/// through catching up: owner words only, no block number and no step to take.
/// How far it got and the agent's step are [`catch_up_note`].
pub fn catch_up_words(_at: u64, _head: u64) -> String {
    "Orbit is still catching up on this Safe's past activity, so recent activity may not \
     show yet."
        .to_string()
}

/// The agent's note beside [`catch_up_words`]: how far the catch-up got, and that a
/// re-run goes on from there, since every finished chunk is saved. Behind [`TECHNICAL_NOTE`].
pub fn catch_up_note(at: u64, head: u64) -> String {
    format!(
        "{TECHNICAL_NOTE}past-activity sync caught up to block {} of {}; another fresh=true \
         read continues from there",
        group_digits(at),
        group_digits(head)
    )
}

pub(crate) fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The opening of a saved-balances sentence, with its time, for a read that
/// stopped part way ("Showing your last saved balances from …").
pub fn saved_balances_from(snapshot_unix: i64) -> String {
    let when = chrono::DateTime::from_timestamp(snapshot_unix, 0)
        .map(|d| format!(" from {}", d.format("%-d %b %Y, %H:%M UTC")))
        .unwrap_or_default();
    format!("Showing your last saved balances{when}.")
}

/// The saved-balances sentence when this Safe's connection cannot read its past
/// activity at all (no chunk moved): a refresh will not help, a connection that
/// serves past activity will. Owner words only, no tool name; the agent's step is
/// [`PAST_ACTIVITY_AGENT_NOTE`].
pub fn past_activity_unreadable_warning(snapshot_unix: i64) -> String {
    format!(
        "{} This Safe's network connection can't read its past activity, so its balances \
         can't refresh. A network connection that keeps older activity fixes this.",
        saved_balances_from(snapshot_unix)
    )
}

mod staleness_words;
pub use staleness_words::{PAST_ACTIVITY_AGENT_NOTE, age_words, stale_snapshot_warnings};

impl RootState {
    /// The one sentence each state is reported with.
    pub fn sentence(self) -> &'static str {
        match self {
            RootState::Matched => "Instructions active.",
            RootState::StaleLocalPin => {
                "Instructions: active on chain, Orbit copy out of date — ask your agent to update it, or update it on the owner page (Settings → Wallet → Orbit configuration)."
            }
            RootState::UnknownRoot => {
                "The Safe's instructions don't match anything Orbit prepared. Check your Safe before acting."
            }
            RootState::NotConfigured => {
                "This Safe authorizes NO instructions: nothing is configured on the Safe or in Orbit."
            }
            RootState::Unreadable => {
                "The Safe's instructions could not be read. Check the network connection, then read again."
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Guardrails {
    /// "OPEN" | "FENCED" | "WALLED" from the module's operatingMode(); falls
    /// back to lockdownMode() on older deployments, "UNKNOWN" if neither
    /// getter exists. Always a string, never an enum int — and accounting is
    /// mode-agnostic: get_portfolio behaves identically in every mode.
    pub operating_mode: String,
    pub paused: bool,
    pub suspended: bool,
    pub max_swap_loss_bps: u64,
    pub max_pos_increase_loss_bps: u64,
    pub max_pos_decrease_loss_bps: u64,
    /// Best-effort: null when the module doesn't expose instrCooldownDuration().
    pub instr_cooldown_s: Option<u64>,
    pub root: String,
    /// `true` | `false` | `"unverifiable"` (RPC failure — see warnings).
    pub root_matches_local_rootfile: RootMatch,
}

/// Render a u256 token amount as a decimal string, trimming trailing zeros
/// but always keeping at least 2 fractional digits (accounting style).
pub fn humanize_u256(v: U256, decimals: u8) -> String {
    let s = v.to_string();
    let d = decimals as usize;
    let (int_part, frac_part) = if s.len() > d {
        (s[..s.len() - d].to_string(), s[s.len() - d..].to_string())
    } else {
        ("0".to_string(), format!("{:0>width$}", s, width = d))
    };
    let trimmed = frac_part.trim_end_matches('0');
    let keep = trimmed.len().max(2.min(d));
    let mut frac: String = frac_part.chars().take(keep).collect();
    if d == 0 {
        frac = "00".to_string();
    } else if frac.len() < 2 {
        frac = format!("{:0<2}", frac);
    }
    format!("{}.{}", int_part, frac)
}

/// NAV = credit - debt, rendered signed.
pub fn nav_string(credit: U256, debt: U256, decimals: u8) -> String {
    if debt <= credit {
        humanize_u256(credit - debt, decimals)
    } else {
        format!("-{}", humanize_u256(debt - credit, decimals))
    }
}

/// An incomplete accounting batch cannot establish total NAV, even when
/// other balance reads produced a nonzero subtotal. Empty requested batches
/// are complete only when the caller actually supplied the empty result.
fn nav_for_accounting_batch(
    credit: U256,
    debt: U256,
    decimals: u8,
    values: Option<&[U256]>,
    expected: usize,
) -> String {
    match values {
        Some(values) if values.len() == expected => nav_string(credit, debt, decimals),
        _ => crate::truth::UNVERIFIABLE.to_string(),
    }
}

fn accounting_value_readable(value: &str, decimals: u8) -> bool {
    if value.is_empty() || value.len() > 160 {
        return false;
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    // humanize_u256 renders at least two places even for a zero-decimal
    // currency. Discard only padding zeroes, never significant precision.
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > usize::from(decimals) {
        return false;
    }
    let scaled = || {
        let scale = U256::from(10).checked_pow(U256::from(decimals))?;
        let whole = whole.parse::<U256>().ok()?.checked_mul(scale)?;
        let fractional = if fraction.is_empty() {
            U256::ZERO
        } else {
            fraction.parse::<U256>().ok()?.checked_mul(
                U256::from(10).checked_pow(U256::from(usize::from(decimals) - fraction.len()))?,
            )?
        };
        whole.checked_add(fractional)
    };
    scaled().is_some()
}

/// NAV requires current accounting-currency values for every nonzero holding.
/// Last-good display prices and token quantities cannot fill a missing value.
fn holdings_priced(balances: &[StoredBalance], positions: &[PositionEntry], decimals: u8) -> bool {
    balances.iter().all(|b| match b.raw.parse::<U256>() {
        Ok(raw) if raw.is_zero() => true,
        Ok(_) => {
            b.decimals.is_some()
                && b.pricing_issue.is_none()
                && b.value
                    .as_deref()
                    .is_some_and(|v| accounting_value_readable(v, decimals))
        }
        Err(_) => false,
    }) && positions.iter().all(|p| {
        let measured_zero = p
            .display
            .holding_evidence
            .as_ref()
            .is_some_and(|e| e.state == "zero" && e.source == "receipt_token_balance");
        measured_zero
            || (p.unit.is_none()
                && matches!(
                    p.valuation_source.as_str(),
                    VALUATION_ACCOUNTING | VALUATION_RECEIPT_TOKEN
                )
                && p.display.pricing_issue.is_none()
                && accounting_value_readable(&p.value, decimals))
    })
}

/// A snapshot older than 3 poll intervals counts as stale.
pub fn stale_after_s(poll_interval_s: u64) -> i64 {
    (poll_interval_s * 3) as i64
}

/// How current a portfolio read must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// Read the chain now (the tools' `fresh=true`).
    Live,
    /// The default for anything a person or agent reads: serve the saved
    /// reading while it is within [`stale_after_s`], read again past it.
    ReReadIfStale,
    /// Internal status reads that only need the saved reading: never read
    /// again just because it is old.
    Cached,
    /// The owner page's Home: the saved reading only, with its age; never a chain
    /// read, even when it is old, a transfer landed since, or none exists yet.
    Saved,
}

/// The one marker for a saved reading served past the refresh window
/// ([`stale_after_s`]) by a reader that does not re-read it.
pub fn stale_reading(saved_unix: i64, now: i64, poll_interval_s: u64) -> Option<String> {
    (now.saturating_sub(saved_unix) > stale_after_s(poll_interval_s)).then(|| {
        let when = chrono::DateTime::from_timestamp(saved_unix, 0)
            .map(|d| d.format("%-d %b %Y, %H:%M UTC").to_string())
            .unwrap_or_else(|| "an unknown time".into());
        format!("This is a saved reading from {when}; it may be out of date.")
    })
}

/// How long an automatic re-read may take before the saved reading is served
/// instead: the background poll's own bound ([`poller::MACHINE_POLL_TIMEOUT_S`]).
///
/// An explicit fresh read, or one with nothing saved, is bounded too, by
/// [`FRESH_READ_BUDGET_S`], so the caller gets an answer (how far the catch-up
/// got) before a one-shot tool call gives up.
pub fn reread_deadline(freshness: Freshness, has_saved: bool) -> Option<std::time::Duration> {
    Some(std::time::Duration::from_secs(
        if freshness != Freshness::Live && has_saved {
            poller::MACHINE_POLL_TIMEOUT_S
        } else {
            FRESH_READ_BUDGET_S
        },
    ))
}

/// The longest a fresh portfolio read runs before it answers with the progress it
/// saved. Below the one-shot CLI's 600 s call limit (`cli::CALL_TIMEOUT`).
pub const FRESH_READ_BUDGET_S: u64 = 540;

/// Run a re-read under `deadline`; running out is an error like any failed
/// read, so the caller serves the saved reading with its warning.
pub async fn reread_within<T>(
    deadline: Option<std::time::Duration>,
    read: impl std::future::Future<Output = crate::Result<T>>,
) -> crate::Result<T> {
    match deadline {
        None => read.await,
        Some(d) => tokio::time::timeout(d, read).await.unwrap_or_else(|_| {
            Err(crate::Error::Config(format!(
                "the live read took longer than {}s",
                d.as_secs()
            )))
        }),
    }
}

/// Whether a portfolio read goes to the chain, or serves the saved reading taken
/// at `cached_ts`. `landed` (a transfer landed after it) and `extra_tokens` (tokens
/// it never measured) force a read for every caller; age forces one only for
/// [`Freshness::ReReadIfStale`].
pub fn needs_reread(
    cached_ts: Option<i64>,
    now: i64,
    poll_interval_s: u64,
    freshness: Freshness,
    landed: bool,
    extra_tokens: bool,
) -> bool {
    if freshness == Freshness::Saved {
        return false;
    }
    let Some(ts) = cached_ts else {
        return true;
    };
    let stale = now.saturating_sub(ts) > stale_after_s(poll_interval_s);
    freshness == Freshness::Live
        || landed
        || extra_tokens
        || (freshness == Freshness::ReReadIfStale && stale)
}

/// How old a saved reading may be before an ordinary ask
/// ([`Freshness::ReReadIfStale`]) reads the chain again. Asks within this window
/// share one reading.
pub fn on_demand_window_s(store: &IndexerStore, mcp: &crate::settings::McpSection) -> u64 {
    crate::rpc_usage::background_interval_s(
        mcp.poll_interval_set,
        mcp.poll_interval_s,
        crate::rpc_usage::effective_mode(store, mcp.rpc_usage_mode),
    )
}

/// An ordinary ask whose saved reading is older than the on-demand window
/// ([`on_demand_window_s`]) reads again. Other freshness levels are [`needs_reread`]'s alone.
pub fn older_than_window(
    cached_ts: Option<i64>,
    now: i64,
    window_s: u64,
    freshness: Freshness,
) -> bool {
    freshness == Freshness::ReReadIfStale
        && cached_ts
            .is_some_and(|ts| now.saturating_sub(ts) > i64::try_from(window_s).unwrap_or(i64::MAX))
}

/// One reading at a time per Safe in this process. An ask that finds a reading
/// under way waits for it instead of starting its own.
pub(crate) fn read_gate(machine: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    type Gates = Mutex<BTreeMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>;
    static GATES: std::sync::OnceLock<Gates> = std::sync::OnceLock::new();
    GATES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(machine.to_string())
        .or_default()
        .clone()
}

/// When this process's last completed reading of a Safe STARTED (unix ms) and the
/// block it read. A reading is shared only on its start, never its completion: one
/// that began before an ask may hold balances from before a write the asker just made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadingStart {
    pub started_ms: i64,
    pub block: u64,
}

fn reading_starts() -> &'static Mutex<BTreeMap<String, ReadingStart>> {
    static STARTS: std::sync::OnceLock<Mutex<BTreeMap<String, ReadingStart>>> =
        std::sync::OnceLock::new();
    STARTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(crate) fn note_reading_start(machine: &str, start: ReadingStart) {
    reading_starts()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(machine.to_string(), start);
}

pub(crate) fn last_reading_start(machine: &str) -> Option<ReadingStart> {
    reading_starts()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(machine)
        .copied()
}

/// What an ask needs before it may take another ask's reading.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShareAsk {
    /// When the ask was made (unix ms).
    pub asked_ms: i64,
    pub freshness: Freshness,
    /// A write or transfer landed after the saved reading (the caller's
    /// `landed`): the ask reads for itself.
    pub landed: bool,
    /// The block a known write or transfer landed in, when known.
    pub landed_block: Option<u64>,
    /// The ask needs tokens the shared reading may not have measured.
    pub extra_tokens: bool,
}

/// Whether the saved reading (`row_block`, the block of the newest saved row)
/// answers `ask` without reading again: only when it is the reading this process
/// recorded (`start`, same block), it STARTED at or after the ask, the ask is not an
/// explicit live read, no write or transfer is said to have landed, its block is
/// at or after a known landed block, and no extra token is asked for. Anything
/// else reads again (fail closed).
pub(crate) fn shares_reading(
    ask: &ShareAsk,
    start: Option<ReadingStart>,
    row_block: Option<u64>,
) -> bool {
    let (Some(start), Some(row_block)) = (start, row_block) else {
        return false;
    };
    ask.freshness != Freshness::Live
        && !ask.landed
        && !ask.extra_tokens
        && start.block == row_block
        && start.started_ms >= ask.asked_ms
        && ask.landed_block.is_none_or(|b| row_block >= b)
}

/// Map operatingMode() to its label. 0=OPEN, 1=FENCED, 2=WALLED. Moved to
/// `makinax::ext`; re-exported at its old path.
pub use makinax::ext::mode_label;

/// Currency label + decimals for the accounting currency. `address(0)` means
/// the OracleRegistry reference currency (18-decimal, effectively USD) — never
/// report the zero address itself.
pub const ORACLE_REFERENCE_CURRENCY: &str = "USD (oracle reference)";
pub const ORACLE_REFERENCE_DECIMALS: u8 = 18;

/// The module's accounting currency and its decimals, read now, the same way a
/// portfolio reading denominates NAV (address(0) is the oracle reference
/// currency). A currency whose decimals can't be read is an error.
pub async fn accounting_currency_now<P: alloy::providers::Provider>(
    module: Address,
    provider: &P,
) -> crate::Result<(String, u8)> {
    let ccy = IMakinaXModule::new(module, provider)
        .accountingCurrency()
        .call()
        .await
        .map_err(|e| Error::Rpc(format!("accountingCurrency: {e}")))?;
    if ccy == Address::ZERO {
        return Ok((
            ORACLE_REFERENCE_CURRENCY.to_string(),
            ORACLE_REFERENCE_DECIMALS,
        ));
    }
    let erc20 = IERC20::new(ccy, provider);
    let symbol = erc20
        .symbol()
        .call()
        .await
        .unwrap_or_else(|_| format!("{ccy:?}"));
    let decimals = erc20.decimals().call().await.map_err(|e| {
        Error::Rpc(format!(
            "decimals() for the accounting currency {ccy:?}: {e}"
        ))
    })?;
    Ok((symbol, decimals))
}

/// Lives in `migrate::types` (neutral, makinax-only); re-exported here.
pub use crate::migrate::types::apply_read_operator;

/// The accounting instructions NAV values in one `accountForPositionBatch`
/// read, and the operational allowance positions it leaves out. One list for
/// the snapshot and the action-time NAV ([`confirmed_nav`]), so the two value
/// the same positions.
pub(crate) fn accounting_batch<'a>(
    lib: &'a InstructionLibrary,
    warnings: &mut Vec<String>,
) -> (
    Vec<(
        &'a crate::instructions::Action,
        crate::chain::module::IMakinaXModule::Instruction,
    )>,
    std::collections::BTreeSet<String>,
) {
    let mut acct_actions = Vec::new();
    let mut operational_ids = std::collections::BTreeSet::new();
    for a in lib.iter().filter(|a| a.kind == ActionKind::Accounting) {
        if crate::instructions::operational::accounting_role(a, lib.iter())
            == crate::instructions::operational::AccountingRole::AllowancePermission
        {
            operational_ids.insert(a.instruction.position_id.to_string());
            continue;
        }
        if a.params.is_empty() {
            match builder::build_instruction(a, &BTreeMap::new()) {
                Ok(inst) => acct_actions.push((a, inst)),
                Err(e) => warnings.push(format!(
                    "position {} skipped: {}",
                    a.instruction.position_id, e
                )),
            }
        } else {
            warnings.push(format!(
                "position {} skipped: accounting action {} requires runtime params",
                a.instruction.position_id, a.qualified_name
            ));
        }
    }
    (acct_actions, operational_ids)
}

pub async fn refresh_snapshot(
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    provider: &RootProvider,
    operator: Option<Address>,
    store: &Mutex<IndexerStore>,
    poll_interval_s: u64,
) -> crate::Result<PortfolioDoc> {
    refresh_snapshot_with(
        machine,
        cfg,
        lib,
        provider,
        operator,
        store,
        poll_interval_s,
        &[],
    )
    .await
}

/// [`refresh_snapshot`] with the chain's configured `endpoints`, so a range one
/// connection refuses is asked of the others before giving up.
#[allow(clippy::too_many_arguments)]
pub async fn refresh_snapshot_on(
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    provider: &RootProvider,
    endpoints: &[String],
    operator: Option<Address>,
    store: &Mutex<IndexerStore>,
    poll_interval_s: u64,
) -> crate::Result<PortfolioDoc> {
    refresh_snapshot_with_event_chunk(
        machine,
        cfg,
        lib,
        provider,
        endpoints,
        operator,
        store,
        poll_interval_s,
        &[],
        crate::settings::McpSection::default().event_chunk_size,
    )
    .await
}

/// Like [`refresh_snapshot`], unioning `extra_tokens` into the idle-balance
/// scan as provenance `"discovered"` (after-swap input+output).
pub async fn refresh_snapshot_with(
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    provider: &RootProvider,
    // accountForPosition[Batch] is operator-gated on-chain: eth_calls are
    // sent FROM this address (config operator_address, else the signer).
    operator: Option<Address>,
    store: &Mutex<IndexerStore>,
    poll_interval_s: u64,
    extra_tokens: &[Address],
) -> crate::Result<PortfolioDoc> {
    refresh_snapshot_with_event_chunk(
        machine,
        cfg,
        lib,
        provider,
        &[],
        operator,
        store,
        poll_interval_s,
        extra_tokens,
        crate::settings::McpSection::default().event_chunk_size,
    )
    .await
}

/// Synchronize the feed-only token inventory before collecting a fresh snapshot.
/// Foreground owner/CLI reads share this path with the background poller.
///
/// Every outcome is remembered for the Safe in this process: a failure as a plain
/// reason ([`last_refresh_failure`]) that a policy refusal can name, a success by clearing it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn refresh_snapshot_with_event_chunk(
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    provider: &RootProvider,
    // The chain's configured endpoints, so the event sync can ask each on its own
    // for a range the hedged provider was refused.
    endpoints: &[String],
    operator: Option<Address>,
    store: &Mutex<IndexerStore>,
    poll_interval_s: u64,
    extra_tokens: &[Address],
    event_chunk_size: u64,
) -> crate::Result<PortfolioDoc> {
    let started_ms = Utc::now().timestamp_millis();
    let out = refresh_snapshot_unrecorded(
        machine,
        cfg,
        lib,
        provider,
        endpoints,
        operator,
        store,
        poll_interval_s,
        extra_tokens,
        event_chunk_size,
    )
    .await;
    match &out {
        Ok(doc) => {
            clear_refresh_failure(machine);
            note_reading_start(
                machine,
                ReadingStart {
                    started_ms,
                    block: doc.block,
                },
            );
        }
        Err(e) => {
            let why = refresh_failure_words(e);
            // Seen in the log when a later check refuses on a stale total (`nav_stale_safe`): the
            // Safe by its name and the plain reason, never an address or an endpoint.
            tracing::warn!(safe = %machine, why = %why, "balance refresh failed; the saved balances stay as they were");
            note_refresh_failure(machine, why);
        }
    }
    out
}

/// The opening words of every event-sync failure, so a reader can tell "past
/// activity could not be read" from any other failed read without parsing
/// provider text.
pub const INVENTORY_SYNC_FAILED: &str = "Portfolio token inventory could not be synchronized";

#[allow(clippy::too_many_arguments)]
async fn refresh_snapshot_unrecorded(
    machine: &str,
    cfg: &MachineConfig,
    lib: &InstructionLibrary,
    provider: &RootProvider,
    endpoints: &[String],
    operator: Option<Address>,
    store: &Mutex<IndexerStore>,
    poll_interval_s: u64,
    extra_tokens: &[Address],
    event_chunk_size: u64,
) -> crate::Result<PortfolioDoc> {
    let expected_chain = crate::chain::chain_id_for(&cfg.chain)
        .ok_or_else(|| Error::Rpc("Portfolio chain identity is unknown".into()))?;
    // An endpoint set's chain id is read once per process (a match is remembered;
    // a mismatch or no answer never is).
    if !batched_reads::chain_known(endpoints, expected_chain) {
        if crate::chain::read_cache::chain_id(provider)
            .await
            .map_err(|e| Error::Rpc(format!("Portfolio chain identity unavailable: {e}")))?
            != expected_chain
        {
            return Err(Error::Rpc("Portfolio RPC belongs to another chain".into()));
        }
        batched_reads::remember_chain(endpoints, expected_chain);
    }
    // A sync stuck on a range every connection refused does not stop the live read:
    // balances and positions don't need the activity record. The parts that do are
    // marked stale below. Any other failure still fails.
    let stuck = match crate::indexer::event_sync::sync_machine_with_endpoints(
        provider,
        endpoints,
        machine,
        cfg,
        store,
        event_chunk_size,
    )
    .await
    {
        Ok(_) => None,
        Err(e) => match crate::indexer::sync_stuck::is_stuck_error(&e)
            .then(|| crate::indexer::sync_stuck::current(&store.lock().unwrap(), machine))
            .flatten()
        {
            Some(rec) => Some(rec),
            None => {
                let text = format!("{INVENTORY_SYNC_FAILED}: {e}");
                // Only a failed connection stays one: the poller may pause the network for it, and
                // an error of Orbit's own store says nothing about the network.
                return Err(match e {
                    Error::Rpc(_) => Error::Rpc(text),
                    _ => Error::Internal(eyre::eyre!("{text}")),
                });
            }
        },
    };
    let _ = poll_interval_s;
    let mut warnings: Vec<String> = Vec::new();
    if let Some(rec) = &stuck {
        warnings.push(history_stale::portfolio_warning(
            rec,
            Utc::now().timestamp(),
        ));
    }
    let module = IMakinaXModule::new(cfg.module, provider);

    // The reading's time is taken before its block, not when it ends: a transfer that
    // lands while the rest is read is newer than the reading (`transfer_landed_since`).
    let read_at = Utc::now();
    let block = provider
        .get_block_number()
        .await
        .map_err(|e| Error::Rpc(format!("get_block_number: {}", e)))?;

    // ── Guardrails ──────────────────────────────────────────────────────
    // Every getter in one Multicall3 request at `block` (one by one where Multicall3
    // is absent). Mode read is best-effort: current deployments expose
    // operatingMode() (0=OPEN 1=FENCED 2=WALLED); older ones expose lockdownMode().
    // Accounting below never branches on the mode.
    let facts = batched_reads::module_facts(provider, cfg.module, block)
        .await
        .map_err(|e| Error::Rpc(format!("module reads: {}", e.0)))?;
    let unread = |what: &str| Error::Rpc(format!("{what}: no answer at block {block}"));
    let (operating_mode, mode_selector) = match (facts.operating_mode, facts.lockdown_mode) {
        (Some(m), _) => (mode_label(m), "operatingMode"),
        (None, Some(true)) => ("WALLED".to_string(), "lockdownMode"),
        (None, Some(false)) => ("OPEN".to_string(), "lockdownMode"),
        (None, None) => {
            warnings.push(
                "operating mode unknown: neither operatingMode() nor lockdownMode() is callable on the module"
                    .to_string(),
            );
            ("UNKNOWN".to_string(), "none")
        }
    };
    let paused = facts.paused.ok_or_else(|| unread("paused"))?;
    let suspended = facts
        .suspended
        .ok_or_else(|| unread("suspendedByProvider"))?;
    // Tolerant read: a failed root fetch degrades to "unverifiable", it must
    // not fail the snapshot or report as a mismatch.
    let onchain_root = match facts.root {
        Some(r) => Some(r),
        None => {
            warnings.push(format!(
                "root match unverifiable: allowedInstrRoot read failed (no answer at block {block})"
            ));
            None
        }
    };
    let max_swap = facts
        .max_swap_loss_bps
        .ok_or_else(|| unread("maxSwapLossBps"))?;
    let max_inc = facts
        .max_increase_loss_bps
        .ok_or_else(|| unread("maxPositionIncreaseLossBps"))?;
    let max_dec = facts
        .max_decrease_loss_bps
        .ok_or_else(|| unread("maxPositionDecreaseLossBps"))?;
    // Best-effort: absent on deployments that predate makina-x @ 6168e175.
    let cooldown = facts.cooldown.map(|v| u64::try_from(v).unwrap_or(u64::MAX));

    // Routed through the canonical predicate rather than plain equality: an empty
    // placeholder library and a module that never had `setAllowedInstrRoot` called
    // both carry `0x00…00`, which must not read as "root matches". The zero-guard
    // lives in `verify::matches`.
    let root_matches = match onchain_root {
        Some(r) if crate::instructions::verify::matches(lib.root(), r) => RootMatch::Known(true),
        Some(r) if r == lib.root() => {
            // Equal, but equal to ZERO — agreement about nothing.
            // The plain sentence is the whole story; no hex on an empty-root Safe.
            warnings.push(RootState::NotConfigured.sentence().to_owned());
            RootMatch::Known(false)
        }
        Some(r) => {
            // This is the landing page: the comparison only says Orbit's copy differs;
            // which way round belongs to the surface that can tell (see `RootState`).
            // The sentence says so and points there.
            warnings.push(
                "Orbit's copy of your permissions doesn't match your wallet's. Your wallet is unaffected; open Settings → Wallet → Orbit configuration to see which is which."
                    .to_owned(),
            );
            warnings.push(format!(
                "{TECHNICAL_NOTE}local rootfile {:?} != on-chain {r:?}; the loaded action library may be stale",
                lib.root()
            ));
            RootMatch::Known(false)
        }
        None => RootMatch::unverifiable(),
    };

    let guardrails = Guardrails {
        operating_mode,
        paused,
        suspended,
        max_swap_loss_bps: u64::try_from(max_swap).unwrap_or(u64::MAX),
        max_pos_increase_loss_bps: u64::try_from(max_inc).unwrap_or(u64::MAX),
        max_pos_decrease_loss_bps: u64::try_from(max_dec).unwrap_or(u64::MAX),
        instr_cooldown_s: cooldown,
        root: onchain_root
            .map(|r| format!("{:?}", r))
            .unwrap_or_else(|| "unverifiable".into()),
        root_matches_local_rootfile: root_matches,
    };

    // ── Accounting currency (address(0) => 18-dec USD reference) ───────
    let acct_ccy = facts
        .accounting_currency
        .ok_or_else(|| unread("accountingCurrency"))?;
    let (ccy_symbol, ccy_decimals) = if acct_ccy == Address::ZERO {
        // address(0) = "use the OracleRegistry reference currency". Report the
        // reference-currency label, never the zero address.
        (
            ORACLE_REFERENCE_CURRENCY.to_string(),
            ORACLE_REFERENCE_DECIMALS,
        )
    } else {
        // A token's symbol and decimals never change, so they come from the persisted
        // token metadata once read; read (in one request) only when the decimals are not known yet.
        let key = format!("{:?}", acct_ccy);
        let known = store
            .lock()
            .unwrap()
            .get_token_meta(&cfg.chain, &key)
            .ok()
            .flatten()
            .filter(|(_, d)| d.is_some());
        let (sym, dec) = match known {
            Some(meta) => meta,
            None => {
                let meta = batched_reads::token_meta(provider, acct_ccy, block)
                    .await
                    .map_err(|e| Error::Rpc(format!("accounting currency metadata: {}", e.0)))?;
                if meta.1.is_some() {
                    let _ = store.lock().unwrap().put_token_meta(
                        &cfg.chain,
                        &key,
                        meta.0.as_deref(),
                        meta.1,
                    );
                }
                meta
            }
        };
        let sym = sym.unwrap_or_else(|| format!("{:?}", acct_ccy));
        // This is the accounting currency's own scale: every NAV figure is denominated
        // in it, so a guess here mis-scales the whole portfolio. No fallback: refuse.
        let dec = dec.ok_or_else(|| {
            Error::Rpc(format!(
                "decimals() for the accounting currency {acct_ccy:?}: no answer at block \
                 {block} — NAV cannot be denominated in a currency whose scale could not be read"
            ))
        })?;
        (sym, dec)
    };

    // ── Position values via accountForPositionBatch ────────────────────
    let (acct_actions, operational_ids) = accounting_batch(lib, &mut warnings);

    // Valuation must not sink the document: on failure the positions go
    // unvalued with a decoded warning, and balances/guardrails still serve.
    let values: Option<Vec<U256>> = if acct_actions.is_empty() {
        Some(Vec::new())
    } else {
        let insts: Vec<_> = acct_actions.iter().map(|(_, i)| i.clone()).collect();
        let group_ids: Vec<U256> = insts.iter().map(|i| i.groupId).collect();
        let call = apply_read_operator(module.accountForPositionBatch(insts, group_ids), operator)
            .block(block.into());
        match call.call().await {
            Ok(v) => Some(v),
            Err(e) => {
                let d = crate::chain::taxonomy::decode_contract_error(&e);
                let mut w = format!(
                    "position valuation unavailable ({}): {}",
                    d.code, d.explanation
                );
                if d.code == "unauthorized_caller" && operator.is_none() {
                    w.push_str(&format!(
                        " No operator address is configured — set \
                         {}.operator_address (read-only builds) or configure a \
                         signer whose address is a registered operator.",
                        crate::settings::SAFE_CONFIG_PATH,
                    ));
                } else if let Some(r) = &d.remediation {
                    w.push_str(&format!(" Remediation: {}", r));
                }
                let ids: Vec<String> = acct_actions
                    .iter()
                    .map(|(_, i)| i.positionId.to_string())
                    .collect();
                warnings.push(format!("{} [affected positions: {}]", w, ids.join(", ")));
                None
            }
        }
    };

    if let Some(values) = &values
        && values.len() != acct_actions.len()
    {
        warnings.push(format!(
            "accounting batch returned {} values for {} positions; NAV is unverifiable",
            values.len(),
            acct_actions.len()
        ));
    }
    let mut credit = U256::ZERO;
    let mut debt = U256::ZERO;
    let previous_snapshot = store
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .ok()
        .flatten();
    let previous_positions: Vec<PositionEntry> = previous_snapshot
        .as_ref()
        .and_then(|row| serde_json::from_str(&row.positions_json).ok())
        .unwrap_or_default();
    let mut positions = Vec::with_capacity(acct_actions.len());
    for (index, (a, inst)) in acct_actions.iter().enumerate() {
        let measured = values.as_ref().and_then(|v| v.get(index)).copied();
        if let Some(value) = measured {
            if inst.isDebt {
                debt += value;
            } else {
                credit += value;
            }
        }
        positions.push(PositionEntry {
            display: PositionDisplay {
                holding_evidence: Some(if measured.is_some_and(|value| !value.is_zero()) {
                    HoldingEvidence::observed(true, "accounting_exposure", block)
                } else {
                    HoldingEvidence::unknown(
                        if measured.is_some() {
                            "zero_accounting_value"
                        } else {
                            "accounting_read_failed"
                        },
                        block,
                    )
                }),
                ..Default::default()
            },
            position_id: inst.positionId.to_string(),
            label: a.qualified_name.clone(),
            description: a
                .instruction
                .description
                .clone()
                .unwrap_or_else(|| format!("{} {} ({})", a.protocol, a.action, a.token)),
            value: measured
                .map(|v| humanize_u256(v, ccy_decimals))
                .unwrap_or_else(|| "unverifiable".into()),
            unit: None,
            valuation_source: if measured.is_some() {
                VALUATION_ACCOUNTING
            } else {
                "unavailable"
            }
            .to_string(),
            is_debt: inst.isDebt,
            group_id: inst.groupId.to_string(),
            last_accounted_block: block,
            // Same `value`, same `isDebt`, carried as one number so a netting caller
            // cannot re-derive the sign convention wrongly.
            exposure_raw: measured.map(|v| Signed::with_is_debt(v, inst.isDebt)),
            protocol: Some(a.protocol.clone()),
        });
    }

    // ── Config-declared tracked positions (no ACCOUNTING instruction) ──
    // Legal in OPEN/FENCED mode: a position that materializes as a receipt token held
    // by the Safe (e.g. an Aave aToken). Value = balanceOf(safe); priced into NAV only
    // when the module's oracle has a feed route for it.
    let oracle = IOracleRegistry::new(cfg.module, provider);
    for (pid, tp) in &cfg.tracked_positions {
        // An ACCOUNTING instruction in the rootfile is always the canonical path, even
        // when its valuation failed (a silent fallback would mask the failure). Ignored visibly.
        if lib.iter().any(|a| {
            a.kind == ActionKind::Accounting && a.instruction.position_id.to_string() == *pid
        }) {
            warnings.push(format!(
                "tracked_positions entry for position {} ignored: the rootfile has an accounting instruction (canonical path used)",
                pid
            ));
            continue;
        }
        let placeholder = PositionEntry {
            display: PositionDisplay {
                holding_evidence: Some(HoldingEvidence::unknown("tracked_read_failed", block)),
                ..Default::default()
            },
            position_id: pid.clone(),
            label: tp
                .label
                .clone()
                .unwrap_or_else(|| format!("tracked:{:?}", tp.token)),
            description: format!("balance of {:?}", tp.token),
            value: "unverifiable".into(),
            unit: None,
            valuation_source: "unavailable".into(),
            is_debt: tp.is_debt,
            group_id: "0".into(),
            last_accounted_block: block,
            exposure_raw: None,
            protocol: None,
        };
        let erc20 = IERC20::new(tp.token, provider);
        let bal = match erc20.balanceOf(cfg.safe).block(block.into()).call().await {
            Ok(b) => b,
            Err(e) => {
                warnings.push(format!(
                    "tracked position {} skipped: balanceOf({:?}) failed: {}",
                    pid, tp.token, e
                ));
                positions.push(placeholder);
                continue;
            }
        };
        let symbol = erc20
            .symbol()
            .call()
            .await
            .unwrap_or_else(|_| format!("{:?}", tp.token));
        // Mirrors the balanceOf arm above: an unreadable scale skips the position with a
        // warning rather than valuing it at a guessed 18 dp.
        let decimals = match erc20.decimals().block(block.into()).call().await {
            Ok(d) => d,
            Err(e) => {
                warnings.push(format!(
                    "tracked position {} skipped: decimals({:?}) failed: {} — valuing it at a \
                     guessed scale would be off by up to 10^12",
                    pid, tp.token, e
                ));
                let mut unreadable = placeholder;
                unreadable.display.holding_evidence = Some(HoldingEvidence::observed(
                    !bal.is_zero(),
                    "receipt_token_balance",
                    block,
                ));
                positions.push(unreadable);
                continue;
            }
        };
        let label = tp
            .label
            .clone()
            .unwrap_or_else(|| format!("tracked:{}", symbol));
        // The rootfile is the only source for this position's venue. A tracked_positions
        // entry names a token, not a protocol, so when no action declares this id the
        // protocol stays unknown and says so.
        let declared = lib
            .iter()
            .find(|a| a.instruction.position_id.to_string() == *pid);
        let description = declared
            .and_then(|a| a.instruction.description.clone())
            .unwrap_or_else(|| format!("balance of {}", symbol));
        let protocol = declared.map(|a| a.protocol.clone());
        if protocol.is_none() {
            warnings.push(format!(
                "position {} has no protocol identity (no rootfile action declares it); it is \
                 grouped as `unknown` for exposure netting and never merged with a named venue",
                pid
            ));
        }

        let mut pricing_issue = None;
        let priced = if bal.is_zero() {
            None
        } else {
            let result = if acct_ccy == Address::ZERO {
                oracle
                    .getReferencePrice(tp.token)
                    .block(block.into())
                    .call()
                    .await
            } else {
                oracle
                    .getPrice(tp.token, acct_ccy)
                    .block(block.into())
                    .call()
                    .await
            };
            match result {
                Ok(price) => Some(price),
                Err(error) => {
                    pricing_issue = Some(PricingIssue::from_error(&error));
                    None
                }
            }
        };

        let price_identity = display_price::Identity {
            chain: cfg.chain.clone(),
            safe: cfg.safe,
            module: cfg.module,
            token: tp.token,
            currency: acct_ccy,
            token_decimals: decimals,
            currency_decimals: ccy_decimals,
        };
        let verified_display_price = if let Some(price) = priced.filter(|v| !v.is_zero()) {
            Some(display_price::VerifiedPrice {
                identity: price_identity.clone(),
                raw: price,
                block,
                observed_unix: Utc::now().timestamp(),
            })
        } else {
            previous_positions
                .iter()
                .find(|old| old.position_id == *pid)
                .and_then(|old| old.display.verified_display_price.clone())
                .filter(|p| p.identity == price_identity)
        };
        let indicative_value = if priced.is_none() && !bal.is_zero() {
            verified_display_price.as_ref().and_then(|price| {
                price.indicative(&price_identity, bal, block, Utc::now().timestamp())
            })
        } else {
            None
        };
        let display = PositionDisplay {
            verified_display_price,
            indicative_value,
            pricing_issue: pricing_issue.clone(),
            holding_evidence: Some(HoldingEvidence::observed(
                !bal.is_zero(),
                "receipt_token_balance",
                block,
            )),
            quantity: Some(humanize_u256(bal, decimals)),
            quantity_unit: Some(symbol.clone()),
            ..Default::default()
        };
        match priced {
            Some(price) => {
                let v = bal * price / U256::from(10u64).pow(U256::from(decimals));
                if tp.is_debt {
                    debt += v;
                } else {
                    credit += v;
                }
                positions.push(PositionEntry {
                    display: display.clone(),
                    position_id: pid.clone(),
                    label,
                    description,
                    value: humanize_u256(v, ccy_decimals),
                    unit: None,
                    valuation_source: VALUATION_RECEIPT_TOKEN.to_string(),
                    is_debt: tp.is_debt,
                    group_id: "0".into(),
                    last_accounted_block: block,
                    exposure_raw: Some(Signed::with_is_debt(v, tp.is_debt)),
                    protocol: protocol.clone(),
                });
            }
            None => {
                if !bal.is_zero() {
                    warnings.push(format!(
                        "position {} valued in {} units (pricing unavailable for {:?}: {}); excluded from NAV",
                        pid, symbol, tp.token, pricing_issue.as_ref().map(|p| p.reason.as_str()).unwrap_or("not priced")
                    ));
                }
                positions.push(PositionEntry {
                    display: display.clone(),
                    position_id: pid.clone(),
                    label,
                    description,
                    value: humanize_u256(bal, decimals),
                    unit: Some(symbol),
                    valuation_source: VALUATION_UNPRICED.to_string(),
                    is_debt: tp.is_debt,
                    group_id: "0".into(),
                    last_accounted_block: block,
                    // `value` here is token units, not accounting currency: exposure is unknown, and unknown is not zero.
                    exposure_raw: None,
                    protocol: protocol.clone(),
                });
            }
        }
    }

    // Positions that appear in the rootfile's management instructions but have no
    // valuation source at all: surfaced in one consolidated warning (the doc has a
    // size budget), never silently dropped.
    {
        use std::collections::BTreeSet;
        let valued: BTreeSet<String> = positions.iter().map(|p| p.position_id.clone()).collect();
        let unknown: BTreeSet<String> = lib
            .iter()
            .filter(|a| a.kind == ActionKind::Management)
            .map(|a| a.instruction.position_id.to_string())
            .filter(|pid| !valued.contains(pid) && !operational_ids.contains(pid))
            .collect();
        if !unknown.is_empty() {
            warnings.push(format!(
                "{} position id(s) have no valuation source (no accounting instruction, no [safes.*.tracked_positions] entry): {}",
                unknown.len(),
                unknown.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }

    // ── Idle Safe balances, valued into NAV via the module's oracle ────
    // Scan universe = rootfile tokens ∪ oracle-feed-registered tokens (from the synced
    // FeedRouteRegistered/Cleared events; the on-chain mapping is private). Feed-only
    // tokens have no rootfile metadata: symbol/decimals are fetched on-chain once and
    // cached in the indexer.
    let rootfile_set: std::collections::BTreeSet<Address> =
        balances::registered_tokens(lib).into_iter().collect();
    let mut idle_inventory_complete = true;
    let feed_set: std::collections::BTreeSet<Address> = {
        let guard = store.lock().unwrap();
        match guard.feed_registered_tokens(machine) {
            Ok(v) => v.iter().filter_map(|a| a.parse().ok()).collect(),
            Err(e) => {
                idle_inventory_complete = false;
                warnings.push(format!(
                    "feed-registered token enumeration failed ({}); scanning rootfile tokens only",
                    e
                ));
                Default::default()
            }
        }
    };
    let universe = balances::scan_universe(&rootfile_set, &feed_set);
    let mut universe = universe;
    for t in extra_tokens {
        if !universe.iter().any(|(a, _)| a == t) {
            universe.push((*t, "discovered"));
        }
    }
    let provenance: std::collections::BTreeMap<Address, &'static str> =
        universe.iter().cloned().collect();
    let scan: Vec<(Address, Option<(Option<String>, Option<u8>)>)> = {
        let guard = store.lock().unwrap();
        universe
            .iter()
            .map(|(t, _)| {
                (
                    *t,
                    guard
                        .get_token_meta(&cfg.chain, &format!("{:?}", t))
                        .ok()
                        .flatten(),
                )
            })
            .collect()
    };
    // Every idle balance (and any missing metadata) in one Multicall3 request at the reading's block.
    let raw_balances = batched_reads::balances_at(provider, cfg.safe, &scan, block).await?;
    {
        // Cache freshly fetched metadata (tokens that had none cached).
        let guard = store.lock().unwrap();
        for (b, (_, cached)) in raw_balances.iter().zip(scan.iter()) {
            if cached.is_none() && (b.symbol.is_some() || b.decimals.is_some()) {
                let _ = guard.put_token_meta(
                    &cfg.chain,
                    &format!("{:?}", b.token),
                    b.symbol.as_deref(),
                    b.decimals,
                );
            }
        }
    }

    let previous_balances: Vec<StoredBalance> = previous_snapshot
        .as_ref()
        .and_then(|row| serde_json::from_str(&row.balances_json).ok())
        .unwrap_or_default();
    let mut stored_balances = Vec::new();
    let mut idle = Vec::new();
    let mut unpriced_idle: Vec<String> = Vec::new();
    for b in &raw_balances {
        // An unparseable balance is not a zero balance: zero is skipped from NAV silently
        // (see the `raw.is_zero()` continue below), which would make a token vanish.
        let raw: U256 = match b.balance.parse() {
            Ok(v) => v,
            Err(e) => {
                idle_inventory_complete = false;
                warnings.push(format!(
                    "idle balance for {:?} could not be read ({:?}: {e}); it is EXCLUDED from \
                     NAV, which is therefore incomplete",
                    b.token, b.balance
                ));
                continue;
            }
        };
        let amount = match b.decimals {
            Some(d) => humanize_u256(raw, d),
            None => b.balance.clone(),
        };
        let registered_in = provenance
            .get(&b.token)
            .copied()
            .unwrap_or("rootfile")
            .to_string();
        // Retain the exact contribution used below for NAV, including measured
        // zero. Unknown prices remain absent on both live and cached reads.
        let price_identity = b.decimals.map(|token_decimals| display_price::Identity {
            chain: cfg.chain.clone(),
            safe: cfg.safe,
            module: cfg.module,
            token: b.token,
            currency: acct_ccy,
            token_decimals,
            currency_decimals: ccy_decimals,
        });
        let mut verified_display_price = previous_balances
            .iter()
            .find(|old| old.address == format!("{:?}", b.token))
            .and_then(|old| old.verified_display_price.clone())
            .filter(|price| Some(&price.identity) == price_identity.as_ref());
        let mut pricing_issue = None;
        let contribution = if raw.is_zero() {
            Some(U256::ZERO)
        } else if b.token == acct_ccy {
            Some(raw)
        } else if let Some(token_dec) = b.decimals {
            let priced = if acct_ccy == Address::ZERO {
                oracle
                    .getReferencePrice(b.token)
                    .block(block.into())
                    .call()
                    .await
            } else {
                oracle
                    .getPrice(b.token, acct_ccy)
                    .block(block.into())
                    .call()
                    .await
            };
            match priced {
                Ok(price) => {
                    verified_display_price = price_identity
                        .clone()
                        .filter(|_| !price.is_zero())
                        .map(|identity| display_price::VerifiedPrice {
                            identity,
                            raw: price,
                            block,
                            observed_unix: Utc::now().timestamp(),
                        });
                    Some(raw * price / U256::from(10u64).pow(U256::from(token_dec)))
                }
                Err(error) => {
                    pricing_issue = Some(PricingIssue::from_error(&error));
                    unpriced_idle
                        .push(b.symbol.clone().unwrap_or_else(|| format!("{:?}", b.token)));
                    None
                }
            }
        } else {
            unpriced_idle.push(format!(
                "{} (no token decimals recorded — pricing it at a guessed scale could be off by \
                 10^12)",
                b.symbol.clone().unwrap_or_else(|| format!("{:?}", b.token))
            ));
            None
        };
        if let Some(value) = contribution {
            credit += value;
        }
        let indicative_value = if contribution.is_none() {
            verified_display_price
                .as_ref()
                .zip(price_identity.as_ref())
                .and_then(|(price, identity)| {
                    price.indicative(identity, raw, block, Utc::now().timestamp())
                })
        } else {
            None
        };
        let stored = StoredBalance {
            verified_display_price,
            indicative_value,
            pricing_issue,
            address: format!("{:?}", b.token),
            symbol: b.symbol.clone(),
            decimals: b.decimals,
            raw: b.balance.clone(),
            amount,
            value: contribution.map(|v| humanize_u256(v, ccy_decimals)),
            registered_in,
        };
        if !raw.is_zero() {
            idle.push(stored.idle_balance());
        }
        stored_balances.push(stored);
    }

    if !unpriced_idle.is_empty() {
        warnings.push(format!(
            "idle balances excluded from NAV (pricing unavailable; see each holding’s pricing_issue): {}",
            unpriced_idle.join(", ")
        ));
    }

    // ── In-flight bridge sends: virtual balance until credited/refunded ─
    let (in_flight, bridges_in_flight, in_flight_warnings, bridges_readable, held_in_balances) =
        in_flight_credit(store, machine, provider, cfg.module, acct_ccy, block).await;
    credit += in_flight;
    warnings.extend(in_flight_warnings);

    if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
        holdings::annotate(
            &mut positions,
            lib,
            provider,
            chain_id,
            cfg.safe,
            block,
            guardrails.root_matches_local_rootfile.is_true(),
            &mut warnings,
        )
        .await;
    }

    receipt_holdings::annotate(
        &mut positions,
        lib,
        provider,
        cfg.safe,
        block,
        guardrails.root_matches_local_rootfile.is_true(),
        &mut warnings,
    )
    .await;
    let holdings_complete = bridges_readable
        && idle_inventory_complete
        && holdings_priced(&stored_balances, &positions, ccy_decimals)
        && bridges_in_flight
            .iter()
            .all(|b| b.valuation_complete == Some(true));
    if !holdings_complete {
        warnings.push("NAV is unverifiable because one or more holdings lack a current accounting-currency value.".into());
    }
    let now = Utc::now();
    let exposure_groups = exposure::group_positions(&positions, &cfg.chain, ccy_decimals);
    let doc = PortfolioDoc {
        machine: machine.to_string(),
        chain: cfg.chain.clone(),
        as_of: read_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        block,
        data_age_seconds: 0,
        nav: Nav {
            amount: if holdings_complete {
                nav_for_accounting_batch(
                    credit,
                    debt,
                    ccy_decimals,
                    values.as_deref(),
                    acct_actions.len(),
                )
            } else {
                crate::truth::UNVERIFIABLE.into()
            },
            currency: ccy_symbol.clone(),
            decimals: Some(ccy_decimals),
        },
        idle_balances: idle,
        positions,
        guardrails,
        policy: None,
        bridges_in_flight,
        exposure_groups,
        history: stuck
            .as_ref()
            .map(|rec| history_stale::doc_marker(rec, now.timestamp())),
        warnings,
    };

    let mut stored_guardrails = serde_json::to_value(&doc.guardrails)
        .map_err(|e| Error::Rpc(format!("Cannot encode snapshot guardrails: {e}")))?;
    stored_guardrails["snapshot_identity"] = serde_json::to_value(SnapshotIdentity {
        chain: cfg.chain.clone(),
        safe: cfg.safe,
        module: cfg.module,
        currency: acct_ccy,
    })
    .map_err(|e| Error::Rpc(format!("Cannot encode snapshot identity: {e}")))?;
    // The value each in-flight op contributed to THIS NAV, so a cached read can
    // value transit and subtract an op that has since landed.
    stored_guardrails["in_flight_valuation"] =
        in_flight_valuation_json(&doc.bridges_in_flight, &held_in_balances);
    stored_guardrails["in_flight_handed_over"] = handed_over_json(&doc.bridges_in_flight);
    stored_guardrails["in_flight_unvalued"] = in_flight_unvalued_json(&doc.bridges_in_flight);
    stored_guardrails["in_flight_in_balances"] = serde_json::json!(held_in_balances);
    let row = SnapshotRow {
        machine: machine.to_string(),
        block,
        ts_unix: read_at.timestamp(),
        nav: doc.nav.amount.clone(),
        nav_currency: ccy_symbol,
        nav_decimals: Some(ccy_decimals),
        positions_json: serde_json::to_string(&doc.positions).unwrap_or_else(|_| "[]".into()),
        balances_json: serde_json::to_string(&stored_balances).unwrap_or_else(|_| "[]".into()),
        guardrails_json: serde_json::to_string(&stored_guardrails).unwrap_or_else(|_| "{}".into()),
        warnings_json: serde_json::to_string(&doc.warnings).unwrap_or_else(|_| "[]".into()),
    };
    // Short lock; never held across an await.
    {
        let guard = store.lock().unwrap();
        guard.still_history_of(machine, cfg)?;
        guard.insert_snapshot(&row)?;
        // Persist which selectors resolved, so interface-version drift is diagnosable from health_check.
        guard.upsert_interface(&crate::indexer::InterfaceRow {
            machine: machine.to_string(),
            chain: cfg.chain.clone(),
            module: format!("{:?}", cfg.module),
            mode_selector: mode_selector.to_string(),
            cooldown_selector_available: cooldown.is_some(),
            detected_unix: now.timestamp(),
        })?;
    }

    Ok(doc)
}

/// Rebuild a serveable doc from a stored snapshot, stamping freshness.
///
/// `bridges_in_flight` is not stored in `SnapshotRow`: it is rebuilt from the ops
/// table on every call via `in_flight_entries`, so a cache-served doc shows the
/// current in-flight list while `nav` is the figure from the last live refresh.
/// Each listed op takes the value the snapshot stored for it, and the credit the
/// stored NAV still carries for an op that has since landed is taken out, so the
/// bridged amount is never counted twice.
pub fn doc_from_snapshot(
    row: &SnapshotRow,
    chain: &str,
    now_unix: i64,
    poll_interval_s: u64,
    extra_warnings: &[String],
    store: &Mutex<IndexerStore>,
) -> PortfolioDoc {
    // An unparseable positions blob must not become an empty list: `positions_unreadable`
    // is threaded into the doc so NAV renders as unknown rather than a smaller number.
    let (mut positions, positions_unreadable): (Vec<PositionEntry>, Option<String>) =
        match serde_json::from_str(&row.positions_json) {
            Ok(p) => (p, None),
            Err(e) => (
                Vec::new(),
                Some(format!(
                    "the positions recorded with this snapshot could not be read ({e}); NAV \
                     cannot be computed over a position set that failed to parse"
                )),
            ),
        };
    for position in &mut positions {
        if let Some(value) = &mut position.display.indicative_value {
            value.age_seconds = now_unix.saturating_sub(value.price.observed_unix);
        }
    }
    // A snapshot whose guardrails could not be parsed must not render as operable and
    // unpaused: the substitute says it is a substitute, and the failure is carried into
    // `warnings`.
    let mut parse_failures: Vec<String> = Vec::new();
    let guardrails: Guardrails = match serde_json::from_str(&row.guardrails_json) {
        Ok(g) => g,
        Err(e) => {
            parse_failures.push(format!(
                "guardrails for this snapshot could not be read ({e}); operating mode, pause \
                 state and loss caps below are UNKNOWN, not defaults — treat this Safe as \
                 unverified until a fresh read succeeds"
            ));
            Guardrails {
                operating_mode: crate::truth::UNVERIFIABLE.into(),
                // `true` is the pessimistic reading: an unreadable snapshot must not present as
                // operable ("is this halted" defaults to `true`).
                paused: true,
                suspended: true,
                max_swap_loss_bps: 0,
                max_pos_increase_loss_bps: 0,
                max_pos_decrease_loss_bps: 0,
                instr_cooldown_s: None,
                root: String::new(),
                root_matches_local_rootfile: RootMatch::unverifiable(),
            }
        }
    };
    let mut balances_readable = true;
    let stored: Vec<StoredBalance> = match serde_json::from_str(&row.balances_json) {
        Ok(b) => b,
        Err(e) => {
            balances_readable = false;
            parse_failures.push(format!(
                "balances for this snapshot could not be read ({e}); NAV below is computed over \
                 an INCOMPLETE set"
            ));
            Vec::new()
        }
    };
    // Every warning the live read recorded must survive a cache-served doc.
    let mut warnings: Vec<String> = match serde_json::from_str(&row.warnings_json) {
        Ok(w) => w,
        Err(e) => vec![format!(
            "the warnings recorded with this snapshot could not be read ({e}) — they are LOST, \
             not absent; do not read the lack of warnings below as a clean bill of health"
        )],
    };
    warnings.extend(parse_failures);

    let age = (now_unix - row.ts_unix).max(0);
    let stale = age > stale_after_s(poll_interval_s);
    // The stuck-history sentence saved with this reading spoke for the moment it was
    // taken; it is said again from the record as it stands now.
    warnings.retain(|w| !history_stale::is_portfolio_warning(w));
    if let Some(rec) = store
        .lock()
        .ok()
        .and_then(|g| crate::indexer::sync_stuck::current(&g, &row.machine))
    {
        warnings.push(history_stale::portfolio_warning_for(&rec, now_unix, !stale));
    }
    if stale {
        warnings.extend(stale_snapshot_warnings(age, poll_interval_s));
    }
    // One freshness sentence: past the refresh window the owner reads "last updated
    // … ago"; a saved-balances opening on another line would say the same thing twice.
    let saved_from = saved_balances_from(row.ts_unix);
    warnings.extend(extra_warnings.iter().filter_map(|w| {
        match w.strip_prefix(saved_from.as_str()).filter(|_| stale) {
            Some(rest) => Some(rest.trim_start().to_string()).filter(|r| !r.is_empty()),
            None => Some(w.clone()),
        }
    }));
    let (mut bridges_in_flight, bridge_warnings, bridges_readable) =
        in_flight_entries(store, &row.machine);
    warnings.extend(bridge_warnings);
    let stored_values = stored_in_flight_values(&row.guardrails_json);
    let mut landed_credit =
        apply_stored_in_flight(&mut bridges_in_flight, stored_values.as_ref(), row.ts_unix);
    let stored_unreadable = stored_in_flight_unreadable(&row.guardrails_json);
    let settled_unstored = settled_since_without_stored_value(
        store,
        &row.machine,
        row.ts_unix,
        stored_in_flight_values(&row.guardrails_json).as_ref(),
    );
    let in_balances = stored_op_ids(&row.guardrails_json, "in_flight_in_balances");
    for e in bridges_in_flight
        .iter_mut()
        .filter(|e| in_balances.contains(&e.op_id))
    {
        e.value_raw = Some(Signed::ZERO);
        e.valuation_complete = Some(true);
    }
    let unvalued = stored_unvalued_ops(&row.guardrails_json);
    for e in bridges_in_flight
        .iter_mut()
        .filter(|e| unvalued.contains(&e.op_id))
    {
        e.valuation_complete = Some(false);
    }
    // An arrived transfer this reading credits is taken out once the receiving Safe's latest
    // reading holds it. One this reading had already handed over is put back while it doesn't: a
    // slow connection can answer later from an older block. Either way it counts exactly once.
    if bridges_in_flight.iter().any(|e| e.arrived) {
        let mut counted =
            counted_at_destination(store, &parsed_pending_bridges(store, &row.machine).0);
        let credited_here = |id: &str| {
            !in_balances.contains(id) && stored_values.as_ref().is_some_and(|s| s.contains_key(id))
        };
        counted.retain(|id, _| credited_here(id));
        landed_credit = landed_credit + hand_over_counted(&mut bridges_in_flight, &counted);
        let handed_over =
            stored_op_values(&row.guardrails_json, "in_flight_handed_over").unwrap_or_default();
        for e in bridges_in_flight
            .iter_mut()
            .filter(|e| credited_here(&e.op_id))
        {
            let Some(value) = handed_over.get(&e.op_id) else {
                continue;
            };
            match e.counted_there.as_mut() {
                Some(there) => there.value = *value,
                None => {
                    e.value_raw = Some(*value);
                    landed_credit = landed_credit - *value;
                }
            }
        }
    }

    // Exposure netting needs the accounting scale, a chain constant this path does
    // not read. An old snapshot row has no `nav_decimals`, so the groups are omitted
    // rather than rendered at a guessed scale.
    let exposure_groups = match row.nav_decimals {
        Some(d) => exposure::group_positions(&positions, chain, d),
        None => {
            if !positions.is_empty() {
                warnings.push(
                    "exposure groups omitted: this snapshot predates the accounting-decimals \
                     column; pass fresh=true for a live read that includes them"
                        .to_string(),
                );
            }
            Vec::new()
        }
    };

    // If any component of NAV could not be valued or parsed, NAV is unknown, not
    // stale or partial-presented-as-total. The explaining warning is already in `warnings`.
    let nav_amount = if let Some(why) = &positions_unreadable {
        warnings.push(format!(
            "NAV is reported as `{}` because {why}",
            crate::truth::UNVERIFIABLE
        ));
        crate::truth::UNVERIFIABLE.to_string()
    } else if stored_unreadable || settled_unstored {
        warnings.push(
            "NAV is unverifiable because transfers between your accounts can't be counted \
             exactly once from the saved reading; a fresh read will settle it."
                .into(),
        );
        crate::truth::UNVERIFIABLE.into()
    } else if !bridges_readable
        || !balances_readable
        || bridges_in_flight
            .iter()
            .any(|b| b.valuation_complete != Some(true))
        || !row
            .nav_decimals
            .is_some_and(|decimals| holdings_priced(&stored, &positions, decimals))
    {
        warnings.push("NAV is unverifiable because saved holdings lack current accounting-currency values; last-good prices are display-only.".into());
        crate::truth::UNVERIFIABLE.into()
    } else if landed_credit.is_zero() {
        row.nav.clone()
    } else {
        match row.nav_decimals.and_then(|d| {
            Signed::parse_humanized(&row.nav, d)
                .ok()
                .map(|n| (n - landed_credit).humanize(d))
        }) {
            Some(v) => v,
            None => {
                warnings.push(
                    "NAV is unverifiable because a transfer that has since landed could not be \
                     taken out of the saved total."
                        .into(),
                );
                crate::truth::UNVERIFIABLE.into()
            }
        }
    };

    PortfolioDoc {
        machine: row.machine.clone(),
        chain: chain.to_string(),
        as_of: chrono::DateTime::from_timestamp(row.ts_unix, 0)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default(),
        block: row.block,
        data_age_seconds: age,
        nav: Nav {
            amount: nav_amount,
            currency: row.nav_currency.clone(),
            decimals: row.nav_decimals,
        },
        idle_balances: stored
            .iter()
            .filter(|b| b.raw != "0")
            .map(StoredBalance::idle_balance)
            .collect(),
        positions,
        guardrails,
        policy: None,
        bridges_in_flight,
        exposure_groups,
        // The activity record's state now, not when this was saved.
        history: store.lock().ok().and_then(|g| {
            crate::indexer::sync_stuck::current(&g, &row.machine)
                .map(|rec| history_stale::doc_marker(&rec, now_unix))
        }),
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one sentence for balances served from the last snapshot: plain words, a
    /// time, a next step, and no provider text.
    #[test]
    fn saved_balances_are_announced_in_plain_words() {
        assert_eq!(
            saved_balances_warning(1_791_296_700),
            "Showing your last saved balances from 6 Oct 2026, 14:25 UTC. We couldn't reach the network just now. Refresh to try again."
        );
        let w = saved_balances_warning(1_791_296_700);
        assert!(
            crate::onboard::owner_words::jargon(&w, &[]).is_empty(),
            "{w}"
        );
    }

    #[tokio::test]
    async fn first_fresh_snapshot_discovers_feed_only_asset_and_inventory_failure_never_records_zero()
     {
        use alloy::{
            primitives::{B256, Bytes},
            providers::{Provider, ProviderBuilder},
            sol_types::{SolEvent, SolValue},
            transports::mock::Asserter,
        };
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("positions.db")).unwrap());
        let mut cfg = crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines
            ["demo"]
            .clone();
        cfg.deploy_block = Some(1);
        let token = Address::repeat_byte(4);
        let lib = InstructionLibrary::empty("no-token-instructions");
        assert!(crate::reads::balances::registered_tokens(&lib).is_empty());
        assert!(
            store
                .lock()
                .unwrap()
                .feed_registered_tokens("demo")
                .unwrap()
                .is_empty()
        );
        let responses = Asserter::new();
        responses.push_success(&format!(
            "0x{:x}",
            crate::chain::chain_id_for(&cfg.chain).unwrap()
        ));
        responses.push_success(&"0x2"); // inventory head
        responses.push_success(&json!([{"address":cfg.module,"topics":[
            IMakinaXModule::FeedRouteRegistered::SIGNATURE_HASH,token.into_word(),Address::repeat_byte(5).into_word(),Address::ZERO.into_word()],
            "data":"0x","blockNumber":"0x1","blockHash":B256::repeat_byte(1),"transactionHash":B256::repeat_byte(2),"transactionIndex":"0x0","logIndex":"0x0","removed":false}]));
        responses.push_success(&"0x2"); // snapshot head
        // Multicall3 has no code on this mock ("0x"), so the getters are read one by one
        // at the reading's block.
        responses.push_success(&Bytes::new());
        responses.push_success(&Bytes::from(U256::from(2).abi_encode()));
        responses.push_failure_msg("execution reverted");
        for value in [0, 0, 0, 50, 50, 50, 0, 0] {
            responses.push_success(&Bytes::from(U256::from(value).abi_encode()));
        }
        // No Multicall3 either, so the idle balances are read one by one.
        responses.push_success(&Bytes::new());
        responses.push_success(&Bytes::from(
            U256::from(10_000_000_000_000_000u64).abi_encode(),
        ));
        responses.push_success(&Bytes::from("WETH".abi_encode()));
        responses.push_success(&Bytes::from(U256::from(18).abi_encode()));
        responses.push_success(&Bytes::from(
            (U256::from(2000) * U256::from(10).pow(U256::from(18))).abi_encode(),
        ));
        let provider = ProviderBuilder::new()
            .connect_mocked_client(responses.clone())
            .erased();
        let doc = refresh_snapshot("demo", &cfg, &lib, &provider, None, &store, 60)
            .await
            .unwrap();
        assert_eq!(doc.idle_balances.len(), 1);
        assert_eq!(doc.idle_balances[0].amount, "0.01");
        assert_eq!(doc.idle_balances[0].registered_in, "feed_only");
        assert_eq!(doc.nav.amount, "20.00");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .feed_registered_tokens("demo")
                .unwrap(),
            vec![format!("{token:?}")]
        );
        assert!(responses.read_q().is_empty());
        for machine in ["demo", "cold-no-inventory"] {
            let failed = Asserter::new();
            failed.push_success(&format!(
                "0x{:x}",
                crate::chain::chain_id_for(&cfg.chain).unwrap()
            ));
            failed.push_failure_msg("Inventory RPC unavailable");
            let provider = ProviderBuilder::new()
                .connect_mocked_client(failed)
                .erased();
            let error = refresh_snapshot(machine, &cfg, &lib, &provider, None, &store, 60)
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("token inventory could not be synchronized")
            );
        }
        assert_eq!(
            store
                .lock()
                .unwrap()
                .latest_snapshot("demo")
                .unwrap()
                .unwrap()
                .nav,
            "20.00"
        );
        assert!(
            store
                .lock()
                .unwrap()
                .latest_snapshot("cold-no-inventory")
                .unwrap()
                .is_none()
        );
        // A stale feed must retain units and last-good display evidence without
        // presenting the remaining priced subtotal (zero here) as total NAV.
        for (block, missing_decimals, raw) in [
            (3, false, 10_000_000_000_000_000u64),
            (4, true, 10_000_000_000_000_000),
            (5, true, 0),
        ] {
            if missing_decimals {
                store
                    .lock()
                    .unwrap()
                    .put_token_meta(&cfg.chain, &format!("{token:?}"), Some("WETH"), None)
                    .unwrap();
            }
            let responses = Asserter::new();
            responses.push_success(&format!(
                "0x{:x}",
                crate::chain::chain_id_for(&cfg.chain).unwrap()
            ));
            responses.push_success(&format!("0x{block:x}"));
            responses.push_success(&json!([]));
            responses.push_success(&format!("0x{block:x}"));
            // No Multicall3 on this mock; one by one.
            responses.push_success(&Bytes::new());
            responses.push_success(&Bytes::from(U256::from(2).abi_encode()));
            responses.push_failure_msg("execution reverted");
            for value in [0, 0, 0, 50, 50, 50, 0, 0] {
                responses.push_success(&Bytes::from(U256::from(value).abi_encode()));
            }
            responses.push_success(&Bytes::new());
            responses.push_success(&Bytes::from(U256::from(raw).abi_encode()));
            if !missing_decimals {
                use alloy::sol_types::SolError;
                let stale = crate::chain::taxonomy::IMakinaXErrors::PriceFeedStale {
                    priceFeed: Address::repeat_byte(5),
                    updatedAt: U256::from(123),
                }
                .abi_encode();
                responses.push_failure(alloy::rpc::json_rpc::ErrorPayload {
                    code: 3,
                    message: "execution reverted".into(),
                    data: Some(
                        serde_json::value::to_raw_value(&format!(
                            "0x{}",
                            alloy::hex::encode(stale)
                        ))
                        .unwrap(),
                    ),
                });
            }
            let provider = ProviderBuilder::new()
                .connect_mocked_client(responses.clone())
                .erased();
            let doc = refresh_snapshot("demo", &cfg, &lib, &provider, None, &store, 60)
                .await
                .unwrap();
            assert!(responses.read_q().is_empty());
            assert_eq!(
                doc.nav.amount,
                if raw == 0 { "0.00" } else { "unverifiable" }
            );
            if raw != 0 {
                assert!(doc.idle_balances[0].value.is_none());
            }
            if !missing_decimals {
                let balance = &doc.idle_balances[0];
                assert_eq!(balance.amount, "0.01");
                assert_eq!(balance.pricing_issue.as_ref().unwrap().code, "stale_oracle");
                assert_eq!(balance.indicative_value.as_ref().unwrap().amount, "20.00");
            }
            // Reopen the durable database, then also replay a row that stored a misleading
            // numeric NAV. Structured holdings must win.
            let reopened =
                Mutex::new(IndexerStore::open(&dir.path().join("positions.db")).unwrap());
            let mut row = reopened
                .lock()
                .unwrap()
                .latest_snapshot("demo")
                .unwrap()
                .unwrap();
            let restored = doc_from_snapshot(&row, &cfg.chain, row.ts_unix + 1, 60, &[], &reopened);
            assert_eq!(restored.nav.amount, doc.nav.amount);
            row.nav = "0.00".into();
            row.warnings_json = "[]".into(); // no dependence on warning wording
            let legacy = doc_from_snapshot(&row, &cfg.chain, row.ts_unix + 1, 60, &[], &reopened);
            assert_eq!(legacy.nav.amount, doc.nav.amount);
            if !missing_decimals {
                assert!(legacy.idle_balances[0].indicative_value.is_some());
                assert_eq!(
                    legacy.idle_balances[0].pricing_issue.as_ref().unwrap().code,
                    "stale_oracle"
                );
            }
        }
        let mut sent = sample_pending_bridge(
            &format!("{token:?}"),
            "10000000000000000",
            crate::bridges::BridgeState::Sent,
        );
        // Mined before the readings below, so their balances no longer hold it.
        sent.sent_block = Some(5);
        insert_bridge_op(
            &store,
            "unpriced-bridge",
            "demo",
            &serde_json::to_string(&sent).unwrap(),
        );
        for (block, balance_fails) in [(6, false), (7, true)] {
            let responses = Asserter::new();
            responses.push_success(&format!(
                "0x{:x}",
                crate::chain::chain_id_for(&cfg.chain).unwrap()
            ));
            responses.push_success(&format!("0x{block:x}"));
            responses.push_success(&json!([]));
            responses.push_success(&format!("0x{block:x}"));
            // No Multicall3 on this mock; one by one.
            responses.push_success(&Bytes::new());
            responses.push_success(&Bytes::from(U256::from(2).abi_encode()));
            responses.push_failure_msg("execution reverted");
            for value in [0, 0, 0, 50, 50, 50, 0, 0] {
                responses.push_success(&Bytes::from(U256::from(value).abi_encode()));
            }
            responses.push_success(&Bytes::new());
            if balance_fails {
                responses.push_failure_msg("balance unavailable");
            } else {
                responses.push_success(&Bytes::from(U256::ZERO.abi_encode()));
                responses.push_success(&Bytes::from(U256::from(18).abi_encode()));
                responses.push_failure_msg("bridge oracle unavailable");
            }
            let provider = ProviderBuilder::new()
                .connect_mocked_client(responses.clone())
                .erased();
            let result = refresh_snapshot("demo", &cfg, &lib, &provider, None, &store, 60).await;
            if balance_fails {
                assert!(result.unwrap_err().to_string().contains("balanceOf"));
            } else {
                let doc = result.unwrap();
                assert_eq!(doc.nav.amount, "unverifiable");
                assert_eq!(doc.bridges_in_flight[0].valuation_complete, Some(false));
                assert_eq!(doc.bridges_in_flight[0].value_raw, Some(Signed::ZERO));
                let mut legacy = store
                    .lock()
                    .unwrap()
                    .latest_snapshot("demo")
                    .unwrap()
                    .unwrap();
                legacy.nav = "0.00".into();
                legacy.warnings_json = "[]".into();
                let cached =
                    doc_from_snapshot(&legacy, &cfg.chain, legacy.ts_unix, 60, &[], &store);
                assert_eq!(cached.nav.amount, "unverifiable");
            }
            assert!(responses.read_q().is_empty());
            let saved = store
                .lock()
                .unwrap()
                .latest_snapshot("demo")
                .unwrap()
                .unwrap();
            assert_eq!(
                saved.block, 6,
                "failed balance read cannot replace the last snapshot"
            );
            assert_eq!(saved.nav, "unverifiable");
        }
    }

    /// Accounting eth_calls MUST carry the operator `from` override: the on-chain gate
    /// checks msg.sender, and an absent from arrives as address(0) => UnauthorizedCaller.
    #[test]
    fn accounting_call_carries_operator_from() {
        use crate::chain::module::IMakinaXModule;
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_http("http://127.0.0.1:1".parse().unwrap());
        let module = IMakinaXModule::new(Address::ZERO, &provider);
        let op: Address = "0x9000000000000000000000000000000000000014"
            .parse()
            .unwrap();

        let with = apply_read_operator(module.accountForPositionBatch(vec![], vec![]), Some(op));
        assert_eq!(with.into_transaction_request().from, Some(op));

        let without = apply_read_operator(module.accountForPositionBatch(vec![], vec![]), None);
        assert_eq!(without.into_transaction_request().from, None);
    }

    #[test]
    fn root_match_serde_tri_state() {
        // Serializes as bare true/false/"unverifiable"…
        assert_eq!(
            serde_json::to_string(&RootMatch::Known(true)).unwrap(),
            "true"
        );
        assert_eq!(
            serde_json::to_string(&RootMatch::Known(false)).unwrap(),
            "false"
        );
        assert_eq!(
            serde_json::to_string(&RootMatch::unverifiable()).unwrap(),
            "\"unverifiable\""
        );
        // …and old snapshots that stored plain bools still deserialize.
        assert_eq!(
            serde_json::from_str::<RootMatch>("true").unwrap(),
            RootMatch::Known(true)
        );
        assert_eq!(
            serde_json::from_str::<RootMatch>("false").unwrap(),
            RootMatch::Known(false)
        );
        assert_eq!(
            serde_json::from_str::<RootMatch>("\"unverifiable\"").unwrap(),
            RootMatch::unverifiable()
        );
    }

    #[test]
    fn humanize_basic() {
        assert_eq!(humanize_u256(U256::from(1234567u64), 4), "123.4567");
        assert_eq!(humanize_u256(U256::from(12_000_000_000u64), 6), "12000.00");
        assert_eq!(humanize_u256(U256::ZERO, 18), "0.00");
        assert_eq!(humanize_u256(U256::from(5u64), 6), "0.000005");
        assert_eq!(humanize_u256(U256::from(42u64), 0), "42.00");
        // 81234.120000 → trims to the 2-digit minimum, keeps significant digits
        assert_eq!(humanize_u256(U256::from(81_234_120_000u64), 6), "81234.12");
    }

    #[test]
    fn mode_label_maps_all_modes() {
        assert_eq!(mode_label(0), "OPEN");
        assert_eq!(mode_label(1), "FENCED");
        assert_eq!(mode_label(2), "WALLED");
        assert_eq!(mode_label(7), "UNKNOWN(7)");
    }

    #[test]
    fn nav_value_validation_accepts_display_padding_and_refuses_overflow() {
        for (value, decimals) in [("0.00", 0), ("1.00", 0), ("0.10", 1), ("0.000001", 6)] {
            assert!(accounting_value_readable(value, decimals));
        }
        for (value, decimals) in [
            ("0.01", 0),
            (".", 18),
            ("unverifiable", 18),
            ("-1", 18),
            ("1e3", 18),
            ("1", 255),
        ] {
            assert!(!accounting_value_readable(value, decimals));
        }
        assert!(!accounting_value_readable(&U256::MAX.to_string(), 18));
        assert!(accounting_value_readable(&U256::MAX.to_string(), 0));
    }

    #[test]
    fn accounting_nav_preserves_missing_and_incomplete_evidence() {
        let credit = U256::from(250);
        let debt = U256::from(100);
        // A readable idle/credit subtotal cannot cover missing accounting debt.
        for values in [
            None,
            Some(&[][..]),
            Some(&[credit][..]),
            Some(&[credit, debt, debt][..]),
        ] {
            assert_eq!(
                nav_for_accounting_batch(credit, debt, 2, values, 2),
                "unverifiable"
            );
        }
        assert_eq!(
            nav_for_accounting_batch(credit, debt, 2, Some(&[credit, debt]), 2),
            "1.50"
        );
        assert_eq!(
            nav_for_accounting_batch(debt, credit, 2, Some(&[debt, credit]), 2),
            "-1.50"
        );
        // A measured zero and a genuinely empty request remain numeric.
        assert_eq!(
            nav_for_accounting_batch(U256::ZERO, U256::ZERO, 2, Some(&[U256::ZERO]), 1),
            "0.00"
        );
        assert_eq!(
            nav_for_accounting_batch(credit, U256::ZERO, 2, Some(&[]), 0),
            "2.50"
        );
        assert_eq!(
            nav_for_accounting_batch(U256::ZERO, U256::ZERO, 2, None, 0),
            "unverifiable"
        );
    }

    #[test]
    fn nav_can_go_negative() {
        assert_eq!(
            nav_string(U256::from(100u64), U256::from(250u64), 2),
            "-1.50"
        );
        assert_eq!(
            nav_string(U256::from(250u64), U256::from(100u64), 2),
            "1.50"
        );
    }

    #[test]
    fn ten_position_doc_fits_in_5kb() {
        let positions: Vec<PositionEntry> = (0..10)
            .map(|i| PositionEntry {
                display: Default::default(),
                position_id: format!("1152921504606846{:03}", i),
                label: "aave_v3.account.USDC".into(),
                description: "aave_v3 account (USDC)".into(),
                value: "34210.559312".into(),
                unit: None,
                valuation_source: VALUATION_ACCOUNTING.to_string(),
                is_debt: i % 3 == 0,
                group_id: "0".into(),
                last_accounted_block: 24_123_456,
                exposure_raw: Some(Signed::with_is_debt(
                    U256::from(34_210_559_312u64),
                    i % 3 == 0,
                )),
                protocol: Some("aavev3".into()),
            })
            .collect();
        let groups = exposure::group_positions(&positions, "base", 6);
        let doc = PortfolioDoc {
            machine: "base-usdc-yield".into(),
            chain: "base".into(),
            as_of: "2026-07-02T10:41:00Z".into(),
            block: 24_123_456,
            data_age_seconds: 42,
            nav: Nav {
                amount: "81234.12".into(),
                currency: "USDC".into(),
                decimals: Some(6),
            },
            idle_balances: (0..5)
                .map(|_| IdleBalance {
                    indicative_value: None,
                    pricing_issue: None,
                    token: "USDC".into(),
                    amount: "12000.00".into(),
                    address: Some("0x1111111111111111111111111111111111111111".into()),
                    value: Some("12000.00".into()),
                    quantity_unit: Some("USDC".into()),
                    registered_in: "both".into(),
                })
                .collect(),
            positions,
            guardrails: Guardrails {
                operating_mode: "WALLED".into(),
                paused: false,
                suspended: false,
                max_swap_loss_bps: 30,
                max_pos_increase_loss_bps: 50,
                max_pos_decrease_loss_bps: 50,
                instr_cooldown_s: Some(3600),
                root: "0x8b09d1c99e2f3b6a4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f7081920abc".into(),
                root_matches_local_rootfile: RootMatch::Known(true),
            },
            policy: Some(serde_json::json!({
                "active": true,
                "mandate_version": 3,
                "remaining_daily_budget": "1500.00",
                "staleness_tier": "fresh",
                "pending_confirmations": 1,
                "policy_is_primary": true,
            })),
            bridges_in_flight: Vec::new(),
            exposure_groups: groups,
            history: None,
            warnings: vec!["accounting data is 42s old (poll interval 60s)".into()],
        };
        // The size budget stays asserted: per position a signed `exposure_raw` and
        // `protocol`, plus one `exposure_groups` block, make netting computable from a
        // snapshot without a chain read.
        let json = serde_json::to_string(&doc).unwrap();
        // Idle address, measured value and quantity unit add at most ~500 bytes
        // for these five rows, avoiding a second live read for owner reporting.
        assert!(json.len() <= 5120, "doc is {} bytes", json.len());
    }

    #[test]
    fn cached_idle_values_preserve_unknown_zero_identity_and_units() {
        let row = crate::indexer::SnapshotRow {
            machine: "m1".into(), block: 42, ts_unix: 1000,
            nav: "1.00".into(), nav_currency: "USDC".into(), nav_decimals: Some(6),
            positions_json: "[]".into(), warnings_json: "[]".into(),
            guardrails_json: r#"{"operating_mode":"WALLED","paused":false,"suspended":false,
                "max_swap_loss_bps":50,"max_pos_increase_loss_bps":50,
                "max_pos_decrease_loss_bps":50,"instr_cooldown_s":null,
                "root":"0x00","root_matches_local_rootfile":false}"#.into(),
            balances_json: r#"[
                {"address":"0x01","symbol":"SAME","decimals":6,"raw":"1000000","amount":"1.000000","value":"1.000000"},
                {"address":"0x02","symbol":"SAME","decimals":6,"raw":"1","amount":"0.000001","value":"0.000000"},
                {"address":"0x03","symbol":"SAME","decimals":6,"raw":"1","amount":"0.000001"},
                {"address":"0x04","symbol":null,"decimals":null,"raw":"123","amount":"123","value":null}
            ]"#.into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("index.db")).unwrap());
        // Exercise the database round trip, not just a display constructor.
        store.lock().unwrap().insert_snapshot(&row).unwrap();
        let restored = store
            .lock()
            .unwrap()
            .latest_snapshot("m1")
            .unwrap()
            .unwrap();
        let doc = doc_from_snapshot(&restored, "base", 1030, 60, &[], &store);
        assert_eq!(doc.idle_balances.len(), 4);
        let values = &doc.idle_balances;
        assert_eq!(values[0].value.as_deref(), Some("1.000000"));
        assert_eq!(values[1].value.as_deref(), Some("0.000000"));
        assert_eq!(values[2].value, None); // legacy snapshot is not measured zero
        assert_eq!(values[3].value, None); // explicitly unpriced
        assert_ne!(values[0].address, values[1].address); // same symbol, distinct tokens
        assert_eq!(values[2].quantity_unit.as_deref(), Some("SAME"));
        assert_eq!(values[3].quantity_unit, None); // raw units are not token quantity
        assert_eq!(values[3].token, "0x04");
        assert_eq!(doc.nav.amount, "unverifiable");
        // Old numeric snapshots cannot bypass structured unpriced/failed
        // tracked-position evidence. A proven zero receipt remains numeric.
        for state in ["nonzero", "unknown", "zero"] {
            let mut legacy = row.clone();
            legacy.nav = "0.00".into();
            legacy.balances_json = "[]".into();
            legacy.positions_json = serde_json::json!([{
                "position_id":"1", "label":"tracked", "description":"receipt",
                "value": if state == "zero" { "0.00" } else { "1.00" },
                "unit":"WETH", "valuation_source":"unpriced", "is_debt":true,
                "group_id":"0", "last_accounted_block":42,
                "holding_evidence":{"state":state,"source":"receipt_token_balance","block":42}
            }])
            .to_string();
            let doc = doc_from_snapshot(&legacy, "base", 1030, 60, &[], &store);
            assert_eq!(
                doc.nav.amount,
                if state == "zero" {
                    "0.00"
                } else {
                    "unverifiable"
                }
            );
        }
        for balances in [
            "{broken",
            r#"[{"address":"0x01","decimals":6,"raw":"bad","amount":"bad"}]"#,
        ] {
            let mut legacy = row.clone();
            legacy.balances_json = balances.into();
            assert_eq!(
                doc_from_snapshot(&legacy, "base", 1030, 60, &[], &store)
                    .nav
                    .amount,
                "unverifiable"
            );
        }
        for balances in [
            "[]",
            r#"[{"address":"0x01","decimals":6,"raw":"1","amount":"0.000001","value":"0.00"}]"#,
        ] {
            let mut legacy = row.clone();
            legacy.balances_json = balances.into();
            legacy.nav = "0.00".into();
            assert_eq!(
                doc_from_snapshot(&legacy, "base", 1030, 60, &[], &store)
                    .nav
                    .amount,
                "0.00"
            );
        }
    }

    #[tokio::test]
    async fn doc_from_snapshot_flags_staleness() {
        let row = crate::indexer::SnapshotRow {
            machine: "m1".into(),
            block: 42,
            ts_unix: 1_000,
            nav: "10.00".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json:
                r#"[{"address":"0xaaaa","symbol":"USDC","decimals":6,"raw":"0","amount":"0.00"}]"#
                    .into(),
            // A real guardrails blob: `"{}"` does not deserialize into `Guardrails` and
            // would exercise the degradation path instead of the staleness logic.
            guardrails_json: r#"{"operating_mode":"OPEN","paused":false,"suspended":false,
                "max_swap_loss_bps":50,"max_pos_increase_loss_bps":50,
                "max_pos_decrease_loss_bps":50,"instr_cooldown_s":null,
                "root":"0x00","root_matches_local_rootfile":true}"#
                .into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());

        // age 500s, poll 60s => stale (threshold 180s)
        let doc = doc_from_snapshot(&row, "base", 1_500, 60, &["rpc degraded".into()], &store);
        assert_eq!(doc.data_age_seconds, 500);
        assert!(doc.warnings.iter().any(|w| w.contains("500s old")));
        assert!(doc.warnings.iter().any(|w| w == "rpc degraded"));
        // zero balances are dropped from idle_balances
        assert!(doc.idle_balances.is_empty());
        // no pending bridge ops for this machine => empty in-flight list
        assert!(doc.bridges_in_flight.is_empty());
        // fresh case: no staleness warning
        let doc2 = doc_from_snapshot(&row, "base", 1_030, 60, &[], &store);
        assert_eq!(doc2.data_age_seconds, 30);
        assert!(doc2.warnings.is_empty());
        let mut funded = row.clone();
        funded.balances_json = r#"[{"address":"0xaaaa","symbol":"USDC","decimals":6,"raw":"10000000","amount":"10.00","value":"10.00","value_raw":"10000000"}]"#.into();
        let healthy = doc_from_snapshot(&funded, "base", 1030, 60, &[], &store);
        assert_eq!(healthy.idle_balances.len(), 1);
        // Fault the real ledger query. An empty bridge component must not turn
        // a known-good saved NAV into a falsely complete current total.
        rusqlite::Connection::open(dir.path().join("t.db"))
            .unwrap()
            .execute_batch("DROP TABLE operations")
            .unwrap();
        let broken = doc_from_snapshot(&funded, "base", 1030, 60, &[], &store);
        assert_eq!(broken.nav.amount, crate::truth::UNVERIFIABLE);
        assert!(
            broken
                .warnings
                .iter()
                .any(|w| w.contains("Bridge ledger is unavailable"))
        );
        assert_eq!(
            broken.guardrails.operating_mode,
            doc2.guardrails.operating_mode
        );
        assert_eq!(broken.positions.len(), doc2.positions.len());
        assert_eq!(broken.idle_balances.len(), 1);
        assert_eq!(
            broken.idle_balances[0].amount,
            healthy.idle_balances[0].amount
        );
        let rpc = alloy::transports::mock::Asserter::new();
        let provider = alloy::providers::ProviderBuilder::new()
            .connect_mocked_client(rpc)
            .erased();
        let (credit, bridges, warnings, complete, _) =
            in_flight_credit(&store, "m1", &provider, Address::ZERO, Address::ZERO, 100).await;
        assert!(
            !complete,
            "fresh reads also preserve the missing-ledger boundary"
        );
        assert!(credit.is_zero() && bridges.is_empty());
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Bridge ledger is unavailable"))
        );
    }

    fn sample_pending_bridge(
        input_token: &str,
        amount: &str,
        state: crate::bridges::BridgeState,
    ) -> crate::bridges::PendingBridge {
        crate::bridges::PendingBridge {
            bridge: "across_v4".into(),
            bridge_id: 1,
            source_chain: "base".into(),
            dest_chain: "arbitrum".into(),
            dest_chain_id: 42161,
            input_token: input_token.into(),
            output_token: input_token.into(),
            input_amount: amount.into(),
            min_output_amount: amount.into(),
            output_amount: amount.into(),
            recipient: "0x1111111111111111111111111111111111111111".into(),
            deposit_id: Some("42".into()),
            source_tx: Some("0xabc".into()),
            sent_block: Some(100),
            sent_unix: 1_800_000_000,
            fill_deadline_unix: Some(1_800_003_600),
            state,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: false,
            dest_scan_from: None,
            dest_scan_window: None,
            refund_scan_from: None,
            dest_scanned_unix: None,
            tracking: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: None,
            settled_by: None,
        }
    }

    fn insert_bridge_op(store: &Mutex<IndexerStore>, id: &str, machine: &str, detail_json: &str) {
        store
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: id.to_string(),
                machine: machine.to_string(),
                kind: "bridge".to_string(),
                status: "pending".to_string(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some("0xabc".into()),
                detail_json: detail_json.to_string(),
                created_unix: 1_800_000_000,
                updated_unix: 1_800_000_000,
            })
            .unwrap();
    }

    /// A transfer the search found later may be in a balance already: it is listed, but counts only
    /// once the destination said it has not received it. A normal send, and a row an older version
    /// found, count from the start.
    #[tokio::test]
    async fn a_transfer_found_later_counts_only_after_the_destination_was_asked() {
        let acct_ccy = Address::repeat_byte(0xc0);
        let provider =
            crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "test")
                .unwrap();
        let found = "cctp-discovered:0xabc:1";
        for (id, noted, expected) in [
            (found, Some(crate::bridges::FOUND_LATER_UNCHECKED), 0u64),
            (found, Some(crate::bridges::RECEIVED_MINT_SEARCHED_AGAIN), 0),
            (found, None, 1000),
            ("op-sent", None, 1000),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
            let mut p = sample_pending_bridge(
                &format!("{acct_ccy:?}"),
                "1000",
                crate::bridges::BridgeState::Sent,
            );
            p.settled_by = noted.map(str::to_string);
            insert_bridge_op(&store, id, "m1", &serde_json::to_string(&p).unwrap());
            let (credit, entries, _, readable, _) =
                in_flight_credit(&store, "m1", &provider, Address::ZERO, acct_ccy, 100).await;
            assert_eq!(credit, U256::from(expected), "{id} {noted:?}");
            assert_eq!(entries.len(), 1, "still listed");
            assert_eq!(entries[0].valuation_complete, Some(true));
            assert!(readable, "the rest of the total stays known");
        }
    }

    /// NAV holds across the flight: a pending bridge send of the ACCOUNTING currency
    /// itself prices as identity (no oracle/RPC needed). A credited (terminal) op
    /// contributes 0 credit and produces no entry even though its operations row is
    /// still marked pending in this fixture; the state inside detail_json governs,
    /// matching `in_flight_raw_by_token`.
    #[tokio::test]
    async fn nav_includes_in_flight_bridge_credit() {
        let acct_ccy: Address = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
            .parse()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());

        let sent = sample_pending_bridge(
            &format!("{:?}", acct_ccy),
            "1000",
            crate::bridges::BridgeState::Sent,
        );
        insert_bridge_op(
            &store,
            "op-sent",
            "m1",
            &serde_json::to_string(&sent).unwrap(),
        );

        let credited = sample_pending_bridge(
            &format!("{:?}", acct_ccy),
            "999999",
            crate::bridges::BridgeState::Credited,
        );
        insert_bridge_op(
            &store,
            "op-credited",
            "m1",
            &serde_json::to_string(&credited).unwrap(),
        );

        // Dead RPC: pricing must never be reached for identity (acct_ccy) tokens.
        let provider =
            crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "test")
                .unwrap();
        let module: Address = "0x2222222222222222222222222222222222222222"
            .parse()
            .unwrap();

        let (credit, entries, warnings, _, _) =
            in_flight_credit(&store, "m1", &provider, module, acct_ccy, 100).await;
        assert_eq!(credit, U256::from(1000u64));
        assert_eq!(
            entries.len(),
            1,
            "the credited op is terminal — not in-flight"
        );
        assert_eq!(entries[0].state, "sent");
        assert_eq!(entries[0].op_id, "op-sent");
        assert!(warnings.is_empty());
    }

    #[tokio::test]
    async fn in_flight_unavailable_price_preserves_cause_and_excludes_credit() {
        use alloy::{
            primitives::Bytes,
            providers::ProviderBuilder,
            sol_types::{SolError, SolValue},
            transports::mock::Asserter,
        };
        for stale in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
            let token = Address::repeat_byte(1);
            let sent = sample_pending_bridge(
                &format!("{token:?}"),
                "1000000",
                crate::bridges::BridgeState::Sent,
            );
            insert_bridge_op(
                &store,
                "op-unpriced",
                "m1",
                &serde_json::to_string(&sent).unwrap(),
            );
            let mock = Asserter::new();
            mock.push_success(&Bytes::from(U256::from(6).abi_encode()));
            if stale {
                let encoded = crate::chain::taxonomy::IMakinaXErrors::PriceFeedStale {
                    priceFeed: Address::repeat_byte(2),
                    updatedAt: U256::from(123),
                }
                .abi_encode();
                mock.push_failure(alloy::rpc::json_rpc::ErrorPayload {
                    code: 3,
                    message: "execution reverted".into(),
                    data: Some(
                        serde_json::value::to_raw_value(&format!(
                            "0x{}",
                            alloy::hex::encode(encoded)
                        ))
                        .unwrap(),
                    ),
                });
            } else {
                mock.push_failure_msg("upstream unavailable");
            }
            let provider = ProviderBuilder::new().connect_mocked_client(mock).erased();
            let (credit, entries, warnings, _, _) = in_flight_credit(
                &store,
                "m1",
                &provider,
                Address::repeat_byte(3),
                Address::ZERO,
                100,
            )
            .await;
            assert_eq!(credit, U256::ZERO);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].valuation_complete, Some(false));
            let warning = warnings.join(" ");
            assert!(warning.contains("price unavailable"), "{warning}");
            assert!(
                warning.contains(if stale { "stale_oracle" } else { "rpc_error" }),
                "{warning}"
            );
            assert!(!warning.contains("no oracle feed route"));
        }
    }

    /// A send with no `sent_block` and no `deposit_id` recovered must NOT contribute
    /// NAV credit (no proof funds left the Safe), but it still shows up in
    /// `bridges_in_flight` and a warning names it. Once `resolve` backfills either
    /// field, the same op is credited normally (`nav_includes_in_flight_bridge_credit`).
    #[tokio::test]
    async fn nav_excludes_unconfirmed_send_but_still_lists_it() {
        let acct_ccy: Address = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
            .parse()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());

        let mut unconfirmed = sample_pending_bridge(
            &format!("{:?}", acct_ccy),
            "1000",
            crate::bridges::BridgeState::Sent,
        );
        unconfirmed.sent_block = None;
        unconfirmed.deposit_id = None;
        insert_bridge_op(
            &store,
            "op-unconfirmed",
            "m1",
            &serde_json::to_string(&unconfirmed).unwrap(),
        );

        let provider =
            crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "test")
                .unwrap();
        let module: Address = "0x2222222222222222222222222222222222222222"
            .parse()
            .unwrap();

        let (credit, entries, warnings, _, _) =
            in_flight_credit(&store, "m1", &provider, module, acct_ccy, 100).await;
        assert_eq!(
            credit,
            U256::ZERO,
            "unconfirmed send must not contribute NAV credit"
        );
        assert_eq!(entries.len(), 1, "still surfaced in bridges_in_flight");
        assert_eq!(entries[0].op_id, "op-unconfirmed");
        assert_eq!(entries[0].valuation_complete, Some(true));
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("op-unconfirmed") && w.contains("not yet confirmed")),
            "{warnings:?}"
        );
    }

    /// Unparseable detail_json must warn, never panic, and must not silently drop the
    /// op from view: it yields no InFlightBridge entry, but the warning names the op.
    #[tokio::test]
    async fn unparseable_bridge_detail_warns_not_panics() {
        let acct_ccy: Address = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"
            .parse()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        insert_bridge_op(&store, "op-bad", "m1", "{not valid json");

        let provider =
            crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "test")
                .unwrap();
        let module: Address = "0x2222222222222222222222222222222222222222"
            .parse()
            .unwrap();

        let (credit, entries, warnings, _, _) =
            in_flight_credit(&store, "m1", &provider, module, acct_ccy, 100).await;
        assert_eq!(credit, U256::ZERO);
        assert!(entries.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("op-bad"), "warning: {}", warnings[0]);
    }

    fn cached_row(in_flight: Option<serde_json::Value>) -> crate::indexer::SnapshotRow {
        let mut g = serde_json::json!({"operating_mode":"OPEN","paused":false,"suspended":false,
            "max_swap_loss_bps":50,"max_pos_increase_loss_bps":50,"max_pos_decrease_loss_bps":50,
            "instr_cooldown_s":null,"root":"0x00","root_matches_local_rootfile":true});
        if let Some(v) = in_flight {
            g["in_flight_valuation"] = v;
        }
        crate::indexer::SnapshotRow {
            machine: "m1".into(),
            block: 42,
            ts_unix: 1_000,
            nav: "10.00".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json:
                r#"[{"address":"0xaaaa","symbol":"USDC","decimals":6,"raw":"0","amount":"0.00"}]"#
                    .into(),
            guardrails_json: g.to_string(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        }
    }

    fn record_bridge(
        store: &Mutex<IndexerStore>,
        id: &str,
        machine: &str,
        state: crate::bridges::BridgeState,
        sent_unix: i64,
        updated_unix: i64,
    ) {
        let mut p = sample_pending_bridge(
            "0x4200000000000000000000000000000000000006",
            "3000000",
            state,
        );
        p.sent_unix = sent_unix;
        store
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: id.into(),
                machine: machine.into(),
                kind: "bridge".into(),
                status: if state.is_terminal() {
                    "executed"
                } else {
                    "pending"
                }
                .into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some("0xab".into()),
                detail_json: serde_json::to_string(&p).unwrap(),
                created_unix: 1,
                updated_unix,
            })
            .unwrap();
    }

    fn record_pending(store: &Mutex<IndexerStore>, id: &str, sent_unix: i64) {
        record_bridge(
            store,
            id,
            "m1",
            crate::bridges::BridgeState::Sent,
            sent_unix,
            1,
        );
    }

    fn amount(doc: &PortfolioDoc) -> Signed {
        Signed::parse_humanized(&doc.nav.amount, 6).unwrap()
    }

    /// A cached snapshot that stored its in-flight values is verifiable.
    #[test]
    fn a_cached_snapshot_values_the_in_flight_ops_it_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        record_pending(&store, "op-a", 900);
        let row = cached_row(Some(
            serde_json::json!([{"op_id": "op-a", "value_raw": "3000000"}]),
        ));
        let doc = doc_from_snapshot(&row, "base", 1_010, 60, &[], &store);
        assert_ne!(doc.nav.amount, crate::truth::UNVERIFIABLE);
        assert_eq!(amount(&doc), Signed::parse_humanized("10", 6).unwrap());
        assert_eq!(
            doc.bridges_in_flight[0].value_raw,
            Some(serde_json::from_value(serde_json::json!("3000000")).unwrap())
        );
        assert_eq!(doc.bridges_in_flight[0].valuation_complete, Some(true));
    }

    /// Credit the snapshot carried for an op that has since landed is subtracted, so
    /// the bridged amount is not counted twice.
    #[test]
    fn a_landed_bridge_is_not_counted_twice() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let row = cached_row(Some(
            serde_json::json!([{"op_id": "op-gone", "value_raw": "4000000"}]),
        ));
        let doc = doc_from_snapshot(&row, "base", 1_010, 60, &[], &store);
        assert_eq!(amount(&doc), Signed::parse_humanized("6", 6).unwrap());
    }

    /// A send made after the snapshot is still in the snapshot's balances.
    #[test]
    fn a_send_after_the_snapshot_needs_no_credit() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        record_pending(&store, "op-new", 1_005);
        let doc = doc_from_snapshot(
            &cached_row(Some(serde_json::json!([]))),
            "base",
            1_010,
            60,
            &[],
            &store,
        );
        assert_eq!(amount(&doc), Signed::parse_humanized("10", 6).unwrap());
    }

    /// A snapshot without stored values behaves as the older reading did.
    #[test]
    fn an_old_snapshot_without_stored_values_stays_unverifiable_in_transit() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        record_pending(&store, "op-a", 900);
        let doc = doc_from_snapshot(&cached_row(None), "base", 1_010, 60, &[], &store);
        assert_eq!(doc.nav.amount, crate::truth::UNVERIFIABLE);
    }

    /// The live read stores exactly the values it could stand behind: an op whose
    /// value is not complete is left out, so a cached read of it stays unverifiable.
    #[test]
    fn only_complete_in_flight_values_are_stored() {
        let entry = |id: &str, v: u64, complete: bool| InFlightBridge {
            op_id: id.into(),
            bridge: "cctp_v2".into(),
            dest_chain: "mainnet".into(),
            dest_chain_id: 1,
            token: "0x4200000000000000000000000000000000000006".into(),
            amount_raw: "1".into(),
            state: "sent".into(),
            sent_unix: 1,
            value_raw: Some(Signed::credit(U256::from(v))),
            valuation_complete: Some(complete),
            tracking_gap: None,
            arrived: false,
            counted_there: None,
        };
        let json = in_flight_valuation_json(
            &[entry("op-a", 7, true), entry("op-b", 0, false)],
            &Default::default(),
        );
        let g = serde_json::json!({ "in_flight_valuation": json }).to_string();
        let stored = stored_in_flight_values(&g).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored["op-a"], Signed::credit(U256::from(7u64)));
        assert!(
            stored_in_flight_values("{}").is_none(),
            "0.1.0 rows store nothing"
        );
        let unvalued =
            serde_json::json!({ "in_flight_unvalued": in_flight_unvalued_json(&[entry("op-a", 7, true), entry("op-b", 0, false)]) })
                .to_string();
        assert_eq!(
            stored_unvalued_ops(&unvalued)
                .into_iter()
                .collect::<Vec<_>>(),
            vec!["op-b".to_string()]
        );
    }

    /// A stored in-flight valuation that cannot be read makes NAV unverifiable, never
    /// the older reading, which would keep the credit of an op that has since landed.
    #[test]
    fn an_unreadable_stored_valuation_is_unverifiable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        let row = cached_row(Some(
            serde_json::json!([{"op_id": "op-gone", "value_raw": "not a number"}]),
        ));
        let doc = doc_from_snapshot(&row, "base", 1_010, 60, &[], &store);
        assert_eq!(doc.nav.amount, crate::truth::UNVERIFIABLE);

        // With the unvalued list unreadable, an op sent "after" the snapshot is never quietly valued at zero.
        record_pending(&store, "op-late", 1_005);
        let mut row = cached_row(Some(serde_json::json!([])));
        let mut g: serde_json::Value = serde_json::from_str(&row.guardrails_json).unwrap();
        g["in_flight_unvalued"] = serde_json::json!("garbage");
        row.guardrails_json = g.to_string();
        let doc = doc_from_snapshot(&row, "base", 1_010, 60, &[], &store);
        assert_eq!(doc.nav.amount, crate::truth::UNVERIFIABLE);
    }

    /// A transfer that left flight after the snapshot and whose value the snapshot did
    /// not store cannot be accounted for once (its funds may be both in the saved
    /// balances and at the destination), so NAV is unverifiable until the next live read.
    #[test]
    fn a_transfer_settled_after_the_snapshot_without_a_stored_value_is_unverifiable() {
        use crate::bridges::BridgeState;
        for stored in [Some(serde_json::json!([])), None] {
            let dir = tempfile::tempdir().unwrap();
            let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
            record_bridge(&store, "op-late", "m1", BridgeState::Credited, 1_005, 1_008);
            let doc =
                doc_from_snapshot(&cached_row(stored.clone()), "base", 1_010, 60, &[], &store);
            assert_eq!(doc.nav.amount, crate::truth::UNVERIFIABLE, "{stored:?}");
        }
        // Settled before the snapshot: already in its balances; nothing to fix.
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        record_bridge(&store, "op-old", "m1", BridgeState::Credited, 900, 950);
        let doc = doc_from_snapshot(
            &cached_row(Some(serde_json::json!([]))),
            "base",
            1_010,
            60,
            &[],
            &store,
        );
        assert_eq!(amount(&doc), Signed::parse_humanized("10", 6).unwrap());
    }

    /// The Safe's own send recorded after its snapshot makes the snapshot stale, so the
    /// acting Safe re-reads before it is judged.
    #[test]
    fn an_own_send_after_the_snapshot_marks_it_stale() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        record_bridge(
            &store,
            "op-new",
            "m1",
            crate::bridges::BridgeState::Sent,
            1_005,
            1_005,
        );
        assert!(transfer_landed_since(&store, "m1", "base", 1_000));
        assert!(
            !transfer_landed_since(&store, "m1", "base", 1_010),
            "re-read since"
        );
        assert!(
            !transfer_landed_since(&store, "m2", "base", 1_000),
            "another Safe's send"
        );
    }

    /// An unreadable ledger or bridge row never hides a landing: the snapshot is treated as stale and re-read.
    #[test]
    fn an_unreadable_bridge_row_after_the_snapshot_forces_a_re_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        store
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "op-bad".into(),
                machine: "src".into(),
                kind: "bridge".into(),
                status: "executed".into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: "{not json".into(),
                created_unix: 1,
                updated_unix: 1_005,
            })
            .unwrap();
        assert!(transfer_landed_since(&store, "dst", "arbitrum", 1_000));
        assert!(!transfer_landed_since(&store, "dst", "arbitrum", 1_010));
    }

    /// A transfer that lands after a Safe's snapshot (credited into its network, or
    /// refunded back to it) marks that snapshot stale, so the next read re-prices.
    #[test]
    fn a_transfer_that_lands_after_the_snapshot_marks_it_stale() {
        use crate::bridges::BridgeState;
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
        // Into arbitrum (the sample's destination), landed at 1_005.
        record_bridge(&store, "op-in", "src", BridgeState::Credited, 900, 1_005);
        assert!(transfer_landed_since(&store, "dst", "arbitrum", 1_000));
        assert!(
            !transfer_landed_since(&store, "dst", "arbitrum", 1_010),
            "already re-read"
        );
        assert!(
            !transfer_landed_since(&store, "other", "base", 1_000),
            "not its network"
        );
        // Refunded back to the sending Safe.
        record_bridge(&store, "op-back", "src", BridgeState::Refunded, 900, 1_020);
        assert!(transfer_landed_since(&store, "src", "base", 1_010));
        assert!(!transfer_landed_since(&store, "other", "base", 1_010));
        // Still in transit: nothing has landed.
        record_bridge(&store, "op-sent", "src", BridgeState::Sent, 900, 1_030);
        assert!(!transfer_landed_since(&store, "dst", "arbitrum", 1_010));
    }
}

#[cfg(test)]
mod pricing_issue_tests {
    use super::*;
    use crate::chain::taxonomy::{IMakinaXErrors, decode_revert};
    use alloy::sol_types::SolError;
    #[test]
    fn distinguishes_stale_feed_from_missing_route_and_unknown_revert() {
        let stale = IMakinaXErrors::PriceFeedStale {
            priceFeed: Address::repeat_byte(1),
            updatedAt: U256::from(123),
        }
        .abi_encode();
        let missing = IMakinaXErrors::PriceFeedRouteNotRegistered {
            token: Address::repeat_byte(2),
        }
        .abi_encode();
        assert_eq!(
            PricingIssue::from_decoded(decode_revert(&stale)).code,
            "stale_oracle"
        );
        assert_eq!(
            PricingIssue::from_decoded(decode_revert(&missing)).code,
            "missing_route"
        );
        assert_eq!(
            PricingIssue::from_decoded(decode_revert(&[1, 2, 3, 4])).code,
            "pricing_error"
        );
    }
}

#[cfg(test)]
mod reread_tests {
    use super::{
        Freshness, needs_reread, reread_deadline, reread_within, stale_after_s, stale_reading,
    };

    /// Readers that serve a saved reading without re-reading it mark it the same way
    /// once it is past the refresh window.
    #[test]
    fn a_saved_reading_past_the_window_is_marked_stale() {
        let now = 1_800_000_000;
        assert_eq!(stale_reading(now - 120, now, 60), None);
        assert_eq!(stale_reading(now - stale_after_s(60), now, 60), None);
        let note = stale_reading(now - 400, now, 60).unwrap();
        assert!(note.starts_with("This is a saved reading from "), "{note}");
        assert!(note.ends_with("it may be out of date."), "{note}");
    }

    /// A read that stopped part way says how far it got and that a re-run goes on
    /// from there; a refresh failure is kept as plain words with no provider text.
    #[test]
    fn partial_progress_and_failures_are_reported_plainly() {
        let w = super::catch_up_words(52_740_000, 52_772_250);
        assert_eq!(
            w,
            "Orbit is still catching up on this Safe's past activity, so recent activity may \
             not show yet."
        );
        let note = super::catch_up_note(52_740_000, 52_772_250);
        assert!(note.starts_with(super::TECHNICAL_NOTE), "{note}");
        assert!(
            note.contains("caught up to block 52,740,000 of 52,772,250"),
            "{note}"
        );
        assert_eq!(
            super::saved_balances_from(1_791_296_700),
            "Showing your last saved balances from 6 Oct 2026, 14:25 UTC."
        );
        let past = super::past_activity_unreadable_warning(1_791_296_700);
        assert!(past.contains("past activity"), "{past}");
        // No tool name in a sentence the owner page shows.
        assert!(!past.contains("health_check"), "{past}");
        assert!(
            crate::onboard::owner_words::jargon(&past, &[]).is_empty(),
            "{past}"
        );
        assert!(super::PAST_ACTIVITY_AGENT_NOTE.starts_with(super::TECHNICAL_NOTE));
        assert!(super::PAST_ACTIVITY_AGENT_NOTE.contains("health_check"));

        let sync = crate::Error::Rpc(format!(
            "{}: get_logs [52729245, 52729254] after 5 retries: HTTP 429 https://mainnet.base.org/key",
            super::INVENTORY_SYNC_FAILED
        ));
        let words = super::refresh_failure_words(&sync);
        assert_eq!(
            words,
            "its network connection couldn't read the Safe's past activity"
        );
        let other = super::refresh_failure_words(&crate::Error::Rpc(
            "Portfolio chain identity unavailable: https://x.example/k".into(),
        ));
        assert!(!other.contains("http"), "{other}");

        super::note_refresh_failure("p147-demo", words.clone());
        assert_eq!(super::last_refresh_failure("p147-demo"), Some(words));
        super::clear_refresh_failure("p147-demo");
        assert_eq!(super::last_refresh_failure("p147-demo"), None);
    }

    /// What a failed fresh read says. Progress is shown only for a catch-up failure
    /// or the time limit; a connection that can't read past activity says what fixes
    /// it; nothing saved fails with the same sentence first.
    #[test]
    fn a_failed_fresh_read_says_what_happened() {
        use super::{FreshReadFailure as F, INVENTORY_SYNC_FAILED, fresh_read_failure};
        let sync = crate::Error::Rpc(format!("{INVENTORY_SYNC_FAILED}: get_logs failed"));
        let late = crate::Error::Config("the live read took longer than 540s".into());
        let other = crate::Error::Rpc("Portfolio chain identity unavailable".into());
        let ts = Some(1_791_296_700);
        let caught = Some((52_740_000, 52_772_250));
        let F::Warn(w, Some(note)) = fresh_read_failure("base-safe", &late, caught, ts) else {
            panic!()
        };
        assert!(
            w.starts_with("Showing your last saved balances from 6 Oct 2026"),
            "{w}"
        );
        assert!(w.contains("still catching up"), "{w}");
        assert!(!w.contains("block"), "{w}");
        assert!(
            note.contains("caught up to block 52,740,000 of 52,772,250"),
            "{note}"
        );
        let F::Warn(w, _) = fresh_read_failure("base-safe", &sync, None, ts) else {
            panic!()
        };
        assert!(w.contains("can't read its past activity"), "{w}");
        assert!(!w.contains("caught up"), "{w}");
        assert_eq!(
            fresh_read_failure("base-safe", &other, caught, ts),
            F::Warn(super::saved_balances_warning(1_791_296_700), None),
            "progress is not claimed for an unrelated failure"
        );
        let F::Fail(f) = fresh_read_failure("base-safe", &sync, caught, None) else {
            panic!()
        };
        assert!(f.contains("caught up to block"), "{f}");
        assert!(
            f.contains("No balances are saved for `base-safe` yet."),
            "{f}"
        );
        let F::Fail(f) = fresh_read_failure("base-safe", &sync, None, None) else {
            panic!()
        };
        assert!(f.contains("no saved balances yet"), "{f}");
    }

    /// A sync that answered nothing (a first read whose checkpoint is only the deploy
    /// block minus one) is not "catching up".
    #[test]
    fn a_sync_that_moved_nothing_is_not_progress() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Mutex::new(
            crate::indexer::IndexerStore::open(&dir.path().join("i.sqlite3")).unwrap(),
        );
        {
            let g = store.lock().unwrap();
            g.set_checkpoint("m3", 999).unwrap();
            g.set_flag("log_sync_head:m3", "5000").unwrap();
            g.set_flag("log_sync_start:m3", "1000").unwrap();
        }
        assert_eq!(super::catch_up_progress_this_run(&store, "m3"), None);
        store.lock().unwrap().set_checkpoint("m3", 1_099).unwrap();
        assert_eq!(
            super::catch_up_progress_this_run(&store, "m3"),
            Some((1_099, 5_000))
        );
    }

    /// An automatic re-read is bounded by the poll's own limit; an explicit fresh read,
    /// or one with nothing saved to fall back on, gets the longer fresh-read budget.
    #[test]
    fn an_automatic_re_read_is_bounded_by_the_poll_limit() {
        let poll = std::time::Duration::from_secs(super::poller::MACHINE_POLL_TIMEOUT_S);
        assert_eq!(reread_deadline(Freshness::ReReadIfStale, true), Some(poll));
        assert_eq!(reread_deadline(Freshness::Cached, true), Some(poll));
        // A fresh read, or one with nothing saved, answers inside the one-shot call limit with how far it got.
        let fresh = std::time::Duration::from_secs(super::FRESH_READ_BUDGET_S);
        assert_eq!(reread_deadline(Freshness::Live, true), Some(fresh));
        assert_eq!(
            reread_deadline(Freshness::ReReadIfStale, false),
            Some(fresh)
        );
        const { assert!(super::FRESH_READ_BUDGET_S < 600) };
    }

    #[tokio::test]
    async fn a_read_that_never_answers_runs_out_as_a_failure() {
        let hung = std::future::pending::<crate::Result<u8>>();
        let got = reread_within(Some(std::time::Duration::from_millis(20)), hung).await;
        assert!(got.is_err());
        let quick = async { Ok::<u8, crate::Error>(7) };
        assert_eq!(
            reread_within(Some(std::time::Duration::from_secs(5)), quick)
                .await
                .unwrap(),
            7
        );
    }

    // A stale snapshot is read again instead of being served; "stale" is three poll intervals.
    #[test]
    fn a_stale_snapshot_is_read_again_unless_the_caller_only_wants_the_cache() {
        let interval = 60;
        let now = 10_000;
        let old = now - stale_after_s(interval) - 1;
        let edge = now - stale_after_s(interval);
        let f = |ts, freshness, landed, extra| {
            needs_reread(ts, now, interval, freshness, landed, extra)
        };
        // No snapshot yet: always read, whoever asks.
        for freshness in [Freshness::Live, Freshness::ReReadIfStale, Freshness::Cached] {
            assert!(f(None, freshness, false, false));
        }
        // Live always reads.
        assert!(f(Some(now), Freshness::Live, false, false));
        // The default user read: stale -> read again; inside the window -> no.
        assert!(f(Some(old), Freshness::ReReadIfStale, false, false));
        assert!(!f(Some(edge), Freshness::ReReadIfStale, false, false));
        assert!(!f(Some(now - 120), Freshness::ReReadIfStale, false, false));
        // A status read that only needs the cache never re-reads.
        assert!(!f(Some(old), Freshness::Cached, false, false));
        // A landed transfer or extra tokens still force a read.
        for freshness in [Freshness::ReReadIfStale, Freshness::Cached] {
            assert!(f(Some(now), freshness, true, false));
            assert!(f(Some(now), freshness, false, true));
        }
    }
}

#[cfg(test)]
mod on_demand_window_tests {
    use super::{Freshness, older_than_window, shares_reading};

    /// An ordinary ask reads again once its saved reading is older than the on-demand
    /// window; an explicit fresh or a saved-only read is decided elsewhere.
    #[test]
    fn an_ordinary_ask_reads_again_past_the_window() {
        let now = 10_000;
        assert!(!older_than_window(
            Some(now - 60),
            now,
            60,
            Freshness::ReReadIfStale
        ));
        assert!(older_than_window(
            Some(now - 61),
            now,
            60,
            Freshness::ReReadIfStale
        ));
        assert!(!older_than_window(None, now, 60, Freshness::ReReadIfStale));
        for f in [Freshness::Live, Freshness::Cached, Freshness::Saved] {
            assert!(!older_than_window(Some(now - 3_600), now, 60, f), "{f:?}");
        }
    }

    fn ask(asked_ms: i64) -> super::ShareAsk {
        super::ShareAsk {
            asked_ms,
            freshness: Freshness::ReReadIfStale,
            landed: false,
            landed_block: None,
            extra_tokens: false,
        }
    }
    fn started(started_ms: i64, block: u64) -> Option<super::ReadingStart> {
        Some(super::ReadingStart { started_ms, block })
    }

    /// A reading that STARTED at or after the ask is shared; one that started
    /// before it never is, even when it finished after the ask.
    #[test]
    fn only_a_reading_started_after_the_ask_is_shared() {
        assert!(shares_reading(&ask(1_000), started(1_000, 50), Some(50)));
        assert!(shares_reading(&ask(1_000), started(1_500, 50), Some(50)));
        assert!(
            !shares_reading(&ask(1_000), started(999, 50), Some(50)),
            "began before the ask: may predate the asker's write"
        );
        assert!(
            !shares_reading(&ask(1_000), None, Some(50)),
            "no recorded start"
        );
        assert!(!shares_reading(&ask(1_000), started(1_500, 50), None));
        assert!(
            !shares_reading(&ask(1_000), started(1_500, 49), Some(50)),
            "the saved row is not the recorded reading"
        );
    }

    #[test]
    fn a_live_ask_never_shares() {
        let live = super::ShareAsk {
            freshness: Freshness::Live,
            ..ask(1_000)
        };
        assert!(!shares_reading(&live, started(2_000, 50), Some(50)));
    }

    #[test]
    fn an_ask_after_a_landed_write_never_shares() {
        let landed = super::ShareAsk {
            landed: true,
            ..ask(1_000)
        };
        assert!(!shares_reading(&landed, started(2_000, 50), Some(50)));
    }

    #[test]
    fn a_known_landed_block_needs_a_reading_at_or_after_it() {
        let at = |b| super::ShareAsk {
            landed_block: Some(b),
            ..ask(1_000)
        };
        assert!(shares_reading(&at(50), started(2_000, 50), Some(50)));
        assert!(!shares_reading(&at(51), started(2_000, 50), Some(50)));
    }

    #[test]
    fn extra_tokens_read_their_own() {
        let extra = super::ShareAsk {
            extra_tokens: true,
            ..ask(1_000)
        };
        assert!(!shares_reading(&extra, started(2_000, 50), Some(50)));
    }

    /// One reading at a time per Safe: a second ask waits for the first.
    #[tokio::test]
    async fn one_reading_at_a_time_per_safe() {
        let a = super::read_gate("r2-gate-a");
        let b = super::read_gate("r2-gate-a");
        let other = super::read_gate("r2-gate-b");
        let held = a.lock().await;
        assert!(b.try_lock().is_err(), "the same Safe waits");
        assert!(other.try_lock().is_ok(), "another Safe does not");
        drop(held);
        assert!(b.try_lock().is_ok());
    }
}

#[cfg(test)]
mod saved_only_tests {
    use super::*;

    /// Home's saved-only read never reads again: not when old, not after a landed
    /// transfer, not with nothing saved.
    #[test]
    fn a_saved_only_read_never_reads_again() {
        let now = 1_000_000;
        for cached in [None, Some(now), Some(now - 10_000)] {
            for landed in [false, true] {
                assert!(!needs_reread(
                    cached,
                    now,
                    60,
                    Freshness::Saved,
                    landed,
                    false
                ));
            }
        }
    }
}

#[cfg(test)]
mod package_ids_tests {
    use super::*;
    use crate::packages::provenance::{MachineProvenance, PackageRef};

    fn package(id: &str) -> PackageRef {
        PackageRef {
            package_id: id.into(),
            has_feed: true,
            directions: Default::default(),
            egress: Vec::new(),
        }
    }

    /// Every position row carries the list of its governing packages; a shared
    /// position lists both, an ungoverned one an empty list.
    #[test]
    fn rows_list_every_governing_package() {
        let position = |pid: &str| {
            serde_json::json!({"position_id":pid,"label":"made.look.T","description":"d",
                "value":"1","is_debt":false,"group_id":"0","last_accounted_block":1})
        };
        let mut doc: PortfolioDoc = serde_json::from_value(serde_json::json!({"machine":"demo","chain":"base",
            "as_of":"2026-10-05T00:00:00Z","block":1,"data_age_seconds":0,
            "nav":{"amount":"10","currency":"USDC","decimals":6},"idle_balances":[],
            "positions":[position("1"), position("2"), position("3")],
            "guardrails":{"operating_mode":"OPEN","max_swap_loss_bps":0,"paused":false,"suspended":false,
                "max_pos_increase_loss_bps":0,"max_pos_decrease_loss_bps":0,"instr_cooldown_s":0,"root":"0x0",
                "root_matches_local_rootfile":true},
            "bridges_in_flight":[],"warnings":[]}))
        .unwrap();
        let mut prov = MachineProvenance::default();
        prov.governors.insert(
            "1".into(),
            vec![package("dialectic/b"), package("dialectic/a")],
        );
        prov.governors
            .insert("2".into(), vec![package("dialectic/a")]);
        attach_package_ids(&mut doc, Some(&prov));
        let v = serde_json::to_value(&doc).unwrap();
        assert_eq!(
            v["positions"][0]["package_ids"],
            serde_json::json!(["dialectic/a", "dialectic/b"])
        );
        assert_eq!(
            v["positions"][1]["package_ids"],
            serde_json::json!(["dialectic/a"])
        );
        assert_eq!(v["positions"][2]["package_ids"], serde_json::json!([]));
        attach_package_ids(&mut doc, None);
        let v = serde_json::to_value(&doc).unwrap();
        assert_eq!(v["positions"][0]["package_ids"], serde_json::json!([]));
    }
}
