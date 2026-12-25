//! What one provider's group looks like after a borrow, for the signed borrowing limit
//! (`global_eval::group_leverage`).
//!
//! The rest of the group comes from the acting Safe's saved reading; the borrowed position is its
//! simulated value after the action. Another Safe's group with the same provider is not mixed in.
use super::{GatheredFacts, PipelineCtx};
use crate::instructions::library::InstructionLibrary;
use crate::policy::overlay_scope::canonical_chain;
use crate::portfolio::{
    PortfolioDoc, PositionEntry, Signed, VALUATION_ACCOUNTING,
    exposure::{ExposureGroup, UNKNOWN_PROTOCOL, group_positions},
};

/// The Safe's sends and its age decide whether a reading may judge a borrow: a borrow Orbit sent
/// a minute ago is not in an older reading. An unreadable ledger is not current.
pub(super) fn is_current(ctx: &PipelineCtx, machine: &str, block: u64, read_unix: i64) -> bool {
    let Some(cfg) = ctx.settings.machines.get(machine) else {
        return false;
    };
    let Ok((_, id)) = canonical_chain(&cfg.chain) else {
        return false;
    };
    let age = chrono::Utc::now().timestamp() - read_unix;
    if age > ctx.settings.mcp.poll_interval_s as i64 * 3 {
        return false;
    }
    let store = ctx.indexer.lock().unwrap();
    // A reading carries the time it began. One saved by an earlier version, or one that is not
    // the saved one, carries its end: it began at most one read's time budget earlier.
    let dated_at_start = matches!(
        store.latest_snapshot(machine),
        Ok(Some(r)) if r.block == block && r.ts_unix == read_unix
            && crate::portfolio::dated_at_start(&r)
    );
    let began = if dated_at_start {
        read_unix
    } else {
        read_unix - crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S as i64
    };
    // The same Safe can be set up under two names, and its network spelled in two ways.
    ctx.settings
        .machines
        .iter()
        .filter(|(_, m)| m.safe == cfg.safe)
        .all(|(name, m)| match canonical_chain(&m.chain) {
            Ok((_, other)) if other != id => true,
            Ok(_) => matches!(store.sent_since_reading(name, block, began), Ok(false)),
            Err(_) => false,
        })
}

fn saved_is_current(ctx: &PipelineCtx, machine: &str) -> bool {
    let row = ctx.indexer.lock().unwrap().latest_snapshot(machine);
    matches!(row, Ok(Some(r)) if is_current(ctx, machine, r.block, r.ts_unix))
}

/// The longest a borrow waits for its reading. It waits under the lock every send takes, where
/// another sender (an exit too) gives up after 90 s. The reading itself goes on in the background.
const READING_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Before a borrow is judged: read the Safe again when its saved reading is not current. Every
/// path to a send judges through here, an approved one too. `read` may join a reading that began
/// before the last send, so it is asked a second time. What is still not current is refused.
pub(super) async fn bring_up_to_date<F: Future<Output = ()>>(
    ctx: &PipelineCtx,
    machine: &str,
    read: impl Fn() -> F,
) {
    let _ = tokio::time::timeout(READING_WAIT, async {
        for _ in 0..2 {
            if saved_is_current(ctx, machine) {
                return;
            }
            read().await;
        }
    })
    .await;
}

/// One live reading of the Safe.
pub(super) async fn read_again(ctx: &PipelineCtx, machine: &str) {
    crate::owner::first_reading::wait(
        crate::owner::first_reading::start(ctx, &[machine.to_owned()]),
        std::time::Duration::from_secs(crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S),
    )
    .await;
}

/// The borrowed position's group after the action, or `None` when the action is no borrow. A
/// value that is missing leaves the group unverifiable, which the rule refuses.
pub(super) fn group_after(
    doc: Option<&PortfolioDoc>,
    lib: Option<&InstructionLibrary>,
    chain: &str,
    gathered: &GatheredFacts,
) -> Option<ExposureGroup> {
    if !gathered.is_debt_position {
        return None;
    }
    let id = gathered.position_id.as_deref()?;
    let saved = doc.and_then(|d| d.positions.iter().find(|p| p.position_id == id));
    // The first borrow has no saved row yet: the signed action names its provider.
    let protocol = lib
        .and_then(|l| {
            l.iter()
                .find(|a| a.instruction.position_id.to_string() == id)
        })
        .map(|a| a.protocol.clone())
        .or_else(|| saved.and_then(|p| p.protocol.clone()));
    let same_unit = doc.is_some_and(|d| d.nav.decimals == Some(gathered.ccy_decimals));
    let borrowed = PositionEntry {
        display: Default::default(),
        position_id: id.into(),
        label: String::new(),
        description: String::new(),
        value: String::new(),
        unit: None,
        valuation_source: VALUATION_ACCOUNTING.into(),
        is_debt: true,
        group_id: String::new(),
        last_accounted_block: 0,
        exposure_raw: gathered
            .position_value_after_raw
            .filter(|_| same_unit && gathered.accounting_measured)
            .map(|raw| Signed::with_is_debt(raw, true)),
        protocol: protocol.clone(),
    };
    let key = protocol.as_deref().unwrap_or(UNKNOWN_PROTOCOL);
    let mut members: Vec<PositionEntry> = doc
        .map(|d| d.positions.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|p| p.position_id != id)
        .filter(|p| p.protocol.as_deref().unwrap_or(UNKNOWN_PROTOCOL) == key)
        .cloned()
        .collect();
    members.push(borrowed);
    group_positions(&members, chain, gathered.ccy_decimals).pop()
}
