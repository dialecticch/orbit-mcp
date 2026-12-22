//! The address a signed permission sends money to, for the limits the owner signed per address.
//! Read from the permission itself (or, for a bridge, from the lane the owner set up), never from
//! a label. An address without such a limit is not affected by anything here.

use alloy::primitives::Address;

use super::{BridgeDestination, PipelineCtx, bridge_destination, resolve_bridge_recipient};
use crate::{
    indexer::store::OperationRow,
    instructions::{Action, InstructionLibrary, operational},
    policy::mandate::Caps,
    writes::{BuiltCall, CallSpec},
};

/// The recipient a permission of an exact transfer shape commits: a token transfer or a gas top-up.
fn committed_recipient(action: &Action) -> Option<Address> {
    operational::decode_erc20(action)
        .map(|t| t.recipient)
        .or_else(|_| operational::decode_fixed(action).map(|t| t.recipient))
        .ok()
}

/// Who receives the money of `call`, when the signed permission fixes it. `None` for everything
/// that stays with the user's own Safes, and for a shape that can't be read
/// (see [`capped_but_unread`]).
pub(super) fn fixed_recipient(
    ctx: &PipelineCtx,
    machine: &str,
    call: &CallSpec,
) -> Option<Address> {
    match call {
        CallSpec::Harvest { action, .. } => {
            committed_recipient(ctx.lib(machine).ok()?.get(action).ok()?)
        }
        CallSpec::Bridge { order } => {
            let cfg = ctx.settings.machines.get(machine)?;
            let to = resolve_bridge_recipient(&ctx.settings, cfg, order).ok()?;
            matches!(
                bridge_destination(&ctx.settings, cfg, order, to),
                BridgeDestination::OwnerRecipient(_)
            )
            .then_some(to)
        }
        _ => None,
    }
}

/// An address with a signed limit that the built transaction names, while who receives the money
/// could not be read. The Safe and its module are in every such transaction and don't count.
pub(super) fn capped_but_unread(
    caps: &Caps,
    call: &CallSpec,
    built: &BuiltCall,
    lib: Option<&InstructionLibrary>,
    own: &[Address],
    read: Option<Address>,
) -> Option<Address> {
    // A reward claim pays the Safe, whoever's address its call carries.
    let claim = matches!(call, CallSpec::Harvest { action, .. }
        if lib.and_then(|l| l.get(action).ok()).is_some_and(crate::writes::reward_claim::is_reward_claim));
    if read.is_some()
        || claim
        || !matches!(
            call,
            CallSpec::Harvest { .. } | CallSpec::ManagePosition { .. }
        )
    {
        return None;
    }
    caps.per_target
        .keys()
        .chain(caps.per_target_daily.keys())
        .filter_map(|k| k.parse::<Address>().ok())
        .filter(|a| !own.contains(a))
        .find(|a| built.data.windows(20).any(|w| w == a.as_slice()))
}

/// Whether a recorded spend without a recipient went to `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Earlier {
    ToIt,
    Elsewhere,
    /// It may have. The caller counts it in full, never as zero.
    Unknown,
}

/// The names Token Transfers gives its permissions are a hash of network, token and recipient, so
/// the same name always means the same recipient.
const BOUND_NAME: &str = ".erc20-allowlist-";

/// A spend recorded before Orbit noted the recipient, judged by its operation record and the
/// permission it names.
pub(super) fn earlier_send(
    op: Option<&OperationRow>,
    lib: Option<&InstructionLibrary>,
    to: Address,
) -> Earlier {
    let Some(detail) =
        op.and_then(|o| serde_json::from_str::<serde_json::Value>(&o.detail_json).ok())
    else {
        return Earlier::Unknown;
    };
    // A send still waiting for its receipt keeps its call one level down, on old rows as text.
    let call = match detail.get("call") {
        Some(serde_json::Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
        Some(call) => call.clone(),
        None => detail.clone(),
    };
    let recorded = detail
        .pointer("/activity_provenance/summary/kind")
        .and_then(|k| k.as_str());
    let transfer = matches!(recorded, Some("erc20_transfer" | "gas_top_up"));
    match recorded.or_else(|| call.get("kind").and_then(|k| k.as_str())) {
        Some("erc20_transfer" | "gas_top_up" | "harvest") => {}
        Some("bridge") => {
            let sent_to = detail
                .get("recipient")
                .or_else(|| call.get("recipient"))
                .or_else(|| call.pointer("/order/recipient"))
                .and_then(|r| r.as_str())
                .and_then(|r| r.parse::<Address>().ok());
            return match sent_to {
                Some(r) if r == to => Earlier::ToIt,
                Some(_) => Earlier::Elsewhere,
                None => Earlier::Unknown,
            };
        }
        Some(_) => return Earlier::Elsewhere,
        None => return Earlier::Unknown,
    }
    let Some(name) = call.get("action").and_then(|a| a.as_str()) else {
        return Earlier::Unknown;
    };
    let verb = name.split('.').nth(1).unwrap_or(name);
    match lib.and_then(|l| l.get(name).ok()) {
        Some(action) => match committed_recipient(action) {
            Some(r) if r == to => Earlier::ToIt,
            // Any other name can be given a new recipient by a later permissions update.
            Some(_) if name.contains(BOUND_NAME) => Earlier::Elsewhere,
            Some(_) => Earlier::Unknown,
            None if transfer || crate::owner_targets::is_kit_egress_verb(verb) => Earlier::Unknown,
            None => Earlier::Elsewhere,
        },
        // Recorded as something other than a transfer when it was sent.
        None if recorded == Some("harvest") && !crate::owner_targets::is_kit_egress_verb(verb) => {
            Earlier::Elsewhere
        }
        None => Earlier::Unknown,
    }
}

/// The ledger rows that count towards one recipient's day, and when the last one that could not be
/// matched to an address leaves it. A release is judged by its charge's `ref_id`, so both are in or
/// both are out.
pub(super) fn rows_to_recipient(
    rows: &[crate::indexer::SpendRow],
    recipient: Address,
    earlier: impl Fn(&str) -> Earlier,
) -> (Vec<crate::indexer::SpendRow>, Option<i64>) {
    let mut unmatched_until: Option<i64> = None;
    let mine = rows
        .iter()
        .filter(|s| match s.recipient.as_deref() {
            Some(to) => to.eq_ignore_ascii_case(&recipient.to_checksum(None)),
            None => match earlier(&s.ref_id) {
                Earlier::ToIt => true,
                Earlier::Elsewhere => false,
                Earlier::Unknown => {
                    if s.kind != "release" && s.notional_raw != "0" {
                        unmatched_until = unmatched_until.max(Some(s.ts_unix + 86_400));
                    }
                    true
                }
            },
        })
        .cloned()
        .collect();
    (mine, unmatched_until)
}
