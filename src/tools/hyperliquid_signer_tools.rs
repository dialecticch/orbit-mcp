//! Hyperliquid signer registration: prepare an owner batch the Safe executes itself
//! (CoreWriter action 9, one call per owner wallet), and read the state back from
//! Hyperliquid's `extraAgents` list. Nothing here sends; no state advances on a proposal.
use super::Service;
use crate::owner::hyperliquid_signer as route;
use alloy::{
    primitives::{Address, U256},
    providers::Provider,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

alloy::sol! {
    #[sol(rpc)]
    interface SignerSafe {
        function nonce() external view returns (uint256);
        function getOwners() external view returns (address[] memory);
        function getThreshold() external view returns (uint256);
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareHyperliquidSignerArgs {
    pub safe: String,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub expected_safe: Address,
    // The docs below ship in the tool schema.
    /// Required: the EIP-155 chain id of this Safe's network, as a number
    /// (list_safes `chain_id`; 999 is HyperEVM, 8453 Base). If it is not this
    /// Safe's chain, nothing is done.
    pub expected_chain_id: u64,
    /// Owner wallets to register, one or several; each must be a current owner.
    #[schemars(with = "Vec<String>")]
    pub wallets: Vec<Address>,
    /// Letters, digits and dashes; several wallets get -2, -3 suffixes.
    pub name: Option<String>,
    /// #174: only on the owner's word. `true` discards a removal of Orbit's
    /// signer that Orbit prepared and that never executed (nothing on chain
    /// changes; the owner must not approve the old removal), then prepares
    /// as usual. Never needed otherwise.
    #[serde(default)]
    pub discard_prepared_removal: bool,
    /// Only on the owner's word, with Orbit's wallet as the only wallet: `true`
    /// prepares a new Hyperliquid key for Orbit in place of the current one.
    #[serde(default)]
    pub replace: bool,
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
}

fn output(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        serde_json::to_string_pretty(&value).map_err(err)?,
    )]))
}

/// Triage (Bench S2 day one): once the state is `registered`, the latest batch is history. No
/// import hint, and only a small `previous_batch` (its id, when it was made, its status) instead
/// of the full batch, so nothing reads as a step to take.
pub(crate) fn registered_view(mut body: Value) -> Value {
    if body["state"] != "registered" {
        return body;
    }
    let Some(obj) = body.as_object_mut() else {
        return body;
    };
    obj.remove("import_hint");
    let batch = obj.remove("batch");
    let status = obj.remove("batch_status");
    obj.remove("execution");
    if let Some(batch) = batch.filter(|b| b.is_object()) {
        obj.insert(
            "previous_batch".into(),
            json!({
                "id": batch["safe_tx_hash"],
                "created_at_ms": batch["created_at_ms"],
                "status": status.unwrap_or(Value::Null),
            }),
        );
    }
    body
}

/// The status answer with `state` and `summary` first, then the rest in key order. Built in order
/// here (this result only); serde_json's maps stay sorted everywhere else.
pub(crate) fn status_output(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        lead_first(&value, &["state", "summary"]).map_err(err)?,
    )]))
}

/// Pretty JSON for an object with the `lead` keys first, in that order. Anything else: as is.
pub(crate) fn lead_first(value: &Value, lead: &[&str]) -> serde_json::Result<String> {
    let Some(obj) = value.as_object() else {
        return serde_json::to_string_pretty(value);
    };
    let keys = lead
        .iter()
        .copied()
        .filter(|k| obj.contains_key(*k))
        .chain(obj.keys().map(String::as_str).filter(|k| !lead.contains(k)));
    let mut lines = Vec::with_capacity(obj.len());
    for k in keys {
        lines.push(format!(
            "  {}: {}",
            serde_json::to_string(k)?,
            serde_json::to_string_pretty(&obj[k])?.replace('\n', "\n  ")
        ));
    }
    Ok(if lines.is_empty() {
        "{}".into()
    } else {
        format!("{{\n{}\n}}", lines.join(",\n"))
    })
}

/// A refusal returned as a tool result (`isError`) with its plain message, so hosts show it to
/// the agent as tool output.
pub(crate) fn refusal_result(e: McpError) -> CallToolResult {
    CallToolResult::error(vec![Content::text(crate::redact::scrub(&e.message))])
}

pub const WAITING_LONG_MS: u64 = 10 * 60 * 1000;

/// L1Read `coreUserExists(address)`.
const CORE_USER_EXISTS: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000810");

pub const NO_CORE_ACCOUNT: &str = "This Safe has no Hyperliquid trading account yet, so Hyperliquid would ignore the registration. Move some USDC to the trading account first, then register.";
pub const CORE_ACCOUNT_UNCONFIRMED: &str = "Orbit couldn't confirm that this Safe has a Hyperliquid trading account. If it doesn't, Hyperliquid ignores the registration; moving some USDC to the trading account first makes sure it counts.";
pub const IGNORED_FOR_NO_ACCOUNT: &str = "Approved on-chain, but this Safe had no Hyperliquid trading account at that moment, so Hyperliquid ignored the registration. Move some USDC to the trading account, then register again; nothing else needs to be undone.";

/// A missing account refuses with the one step that works; an unreadable answer warns and lets
/// the owner decide.
pub(crate) fn core_account_gate(
    exists: Option<bool>,
) -> Result<Option<&'static str>, &'static str> {
    match exists {
        Some(true) => Ok(None),
        Some(false) => Err(NO_CORE_ACCOUNT),
        None => Ok(Some(CORE_ACCOUNT_UNCONFIRMED)),
    }
}

fn short(address: Address) -> String {
    let text = format!("{address:#x}");
    format!("{}…{}", &text[..6], &text[text.len() - 4..])
}

/// Issue 199 Y1: what a re-add batch also does when executing it lifts a removal's stop. Shown on
/// the approve page and in the batch description, only then ([`readd_would_lift`]).
pub(crate) const READD_RESUMES_LINE: &str =
    "Approving this also lets Orbit use its Hyperliquid key for this wallet again.";

fn batch_view(a: &route::Artifact, lifts_stop: bool) -> Value {
    let mut items: Vec<String> = a
        .signers
        .iter()
        .map(|s| format!("Register {} as Hyperliquid signer for this Safe", s.name))
        .collect();
    if lifts_stop && a.resumes_line {
        items.push(READD_RESUMES_LINE.into());
    }
    json!({
        "safe_tx_hash": a.safe_tx_hash,
        "nonce": a.preimage.nonce,
        "signers": a.signers,
        "items": items,
        "calls": crate::onboard::batch_show::render(&a.preimage),
        "tx_builder_json": a.tx_builder_json,
        "simulation": a.simulation,
        "created_at_ms": a.created_at_ms,
    })
}

/// The signer state machine, decided only from what Hyperliquid lists and what the chain says
/// about the latest batch.
#[cfg(test)]
pub(crate) fn decide(
    listed: Option<&[route::Signer]>,
    owners: &[Address],
    batch: Option<(&route::Artifact, &str, Option<u64>)>,
    now_ms: u64,
    ignored_for_no_account: bool,
) -> (String, Vec<Value>, String) {
    decide_with(
        listed,
        owners,
        batch,
        now_ms,
        ignored_for_no_account,
        &Standing {
            // No expiry information: every listed owner wallet counts.
            everyone: true,
            ..Standing::default()
        },
    )
}

/// What the shared rule (`hl_agent::signer_view`) says about the listed agents; both views
/// derive their state from it.
#[derive(Default)]
pub(crate) struct Standing {
    /// Lapsed (or unreadable-expiry) registrations among the listed agents.
    pub lapsed: Vec<Address>,
    /// Orbit's operator wallet, if one is configured.
    pub operator: Option<Address>,
    /// The local stop switch is engaged.
    pub stopped: bool,
    /// Test shim: treat every listed wallet as usable.
    pub everyone: bool,
    /// The live permissions carry Orbit's signer step and Orbit's use of it isn't stopped or
    /// declined: Orbit registers its key the next time it needs it.
    pub step_approved: bool,
}

pub(crate) fn decide_with(
    listed: Option<&[route::Signer]>,
    owners: &[Address],
    batch: Option<(&route::Artifact, &str, Option<u64>)>,
    now_ms: u64,
    ignored_for_no_account: bool,
    standing: &Standing,
) -> (String, Vec<Value>, String) {
    let is_lapsed = |a: &Address| standing.lapsed.contains(a);
    let usable = |a: &Address| {
        standing.everyone
            || (!is_lapsed(a) && (owners.contains(a) || standing.operator == Some(*a)))
    };
    let mut signers: Vec<Value> = vec![];
    if let Some(listed) = listed {
        for s in listed {
            signers.push(json!({"address": s.address, "name": s.name, "owner": owners.contains(&s.address), "state": if is_lapsed(&s.address) { "expired" } else { "registered" }}));
        }
    }
    let pending: Vec<&route::Signer> = batch
        .filter(|(_, status, _)| *status == "awaiting_owner_execution" || *status == "executed")
        .map(|(a, _, _)| {
            a.signers
                .iter()
                .filter(|s| !listed.is_some_and(|l| l.iter().any(|x| x.address == s.address)))
                .collect()
        })
        .unwrap_or_default();
    let batch_status = batch.map(|(_, s, _)| s).unwrap_or("none");
    for s in &pending {
        signers.push(json!({"address": s.address, "name": s.name, "owner": owners.contains(&s.address), "state": if batch_status == "executed" { "approved_waiting" } else { "registering" }}));
    }
    let names = |list: &[&route::Signer]| {
        list.iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (state, summary) = match listed {
        None => match batch_status {
            "awaiting_owner_execution" if !pending.is_empty() => (
                "registering",
                format!(
                    "Registering {}. Import the batch in your Safe app and approve it there; this page updates by itself.",
                    names(&pending)
                ),
            ),
            _ => (
                "read_failed",
                "Hyperliquid is busy right now; the signer status will update when it answers."
                    .to_owned(),
            ),
        },
        Some(list)
            if pending.is_empty()
                && list.iter().any(|s| usable(&s.address))
                && standing.stopped
                && !list
                    .iter()
                    .any(|s| usable(&s.address) && owners.contains(&s.address)) =>
        {
            ("stopped", crate::hl_agent::SIGNER_STOPPED_SUMMARY.to_owned())
        }
        Some(list) if pending.is_empty() && list.iter().any(|s| usable(&s.address)) => (
            "registered",
            format!(
                "Registered: {}.",
                list.iter()
                    .filter(|s| usable(&s.address))
                    .map(|s| format!(
                        "{} · {} ({})",
                        if s.name.is_empty() { "unnamed" } else { &s.name },
                        short(s.address),
                        if owners.contains(&s.address) { "your approval key" } else if standing.operator == Some(s.address) { "Orbit's signer" } else { "not one of your approval keys" }
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        ),
        Some(_) if !pending.is_empty() && batch_status == "executed" => {
            let executed_at = batch.and_then(|(_, _, at)| at);
            (
                "approved_waiting",
                if ignored_for_no_account {
                    IGNORED_FOR_NO_ACCOUNT.to_owned()
                } else if executed_at.is_some_and(|at| now_ms.saturating_sub(at) > WAITING_LONG_MS) {
                    // CoreWriter is fire-and-forget: the Safe transaction succeeding says nothing
                    // about HyperCore accepting the action, and an over-long name is dropped without
                    // a word, so name that cause rather than asking someone to keep checking.
                    if let Some(bad) = pending
                        .iter()
                        .find(|s| !crate::owner::hyperliquid_signer::valid_name(&s.name))
                    {
                        format!(
                            "Approved on-chain, but Hyperliquid will not list `{}`: an agent name must be 1 to 16 characters, and HyperCore discards a longer one without reporting an error. Register again with a shorter name; nothing is wrong with your Safe and nothing needs to be sent twice.",
                            bad.name
                        )
                    } else {
                        "Approved on-chain, but Hyperliquid hasn't listed the signer yet. Check again in a few minutes; nothing needs to be sent twice.".to_owned()
                    }
                } else {
                    "Approved. Waiting for Hyperliquid to list the signer.".to_owned()
                },
            )
        }
        Some(_) if !pending.is_empty() => (
            "registering",
            format!(
                "Registering {}. Import the batch in your Safe app and approve it there; this page updates by itself.",
                names(&pending)
            ),
        ),
        Some(list) if list.iter().any(|s| is_lapsed(&s.address)) => (
            "expired",
            crate::hl_agent::SIGNER_EXPIRED_SUMMARY.to_owned(),
        ),
        Some(_) if standing.step_approved => (
            "not_registered",
            "Approved. Orbit registers its own key on Hyperliquid the next time it needs it."
                .to_owned(),
        ),
        Some(_) => (
            "not_registered",
            "No signer yet. Register one of your approval keys so it can adjust leverage and margin for this wallet."
                .to_owned(),
        ),
    };
    (state.to_owned(), signers, summary)
}

/// The block whose state decides whether Hyperliquid processed a CoreWriter action that landed
/// in `landed`: the account must exist before the block is built, so the state after `landed - 1`.
pub(crate) fn account_check_block(landed: u64) -> u64 {
    landed.saturating_sub(1)
}

/// DIA-3417: whether a registration request names Orbit's own wallet: its operator (how agents
/// have always named it) or its separate Hyperliquid key.
pub(crate) fn names_orbit(wallets: &[Address], orbit: &[Address]) -> bool {
    wallets.iter().any(|w| orbit.contains(w))
}

/// DIA-3417: the wallets a registration actually names: Orbit's own wallet, however it was named,
/// becomes its separate Hyperliquid `key`. The operator is never registered.
pub(crate) fn registered_wallets(
    wallets: &[Address],
    orbit: &[Address],
    key: Address,
) -> Vec<Address> {
    let mut out: Vec<Address> = Vec::with_capacity(wallets.len());
    for w in wallets {
        let w = if orbit.contains(w) { key } else { *w };
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The signer step must not run while the owner's stop is engaged, the perps draft declines the
/// signer, or a removal is prepared.
pub(crate) fn signer_step_held(local_stop: bool, declined: bool, removal_prepared: bool) -> bool {
    local_stop || declined || removal_prepared
}

/// What declining the signer adds to a permissions update that drops a live step.
/// `Ok(Some(names))`: remove those names in the same batch; `Ok(None)`: nothing is registered,
/// dropping the step is the whole change; `Err`: the step was sent and Hyperliquid doesn't list it
/// yet, so dropping only the step would leave the registration that lands later.
///
/// The wait is bounded: once the send is older than [`WAITING_LONG_MS`], dropping the step goes
/// ahead, and a late registration is caught by [`declined_still_listed`]. A send whose time isn't
/// known waits.
pub(crate) fn decline_plan(
    listed_names: Vec<String>,
    step_sent_at_ms: Option<Option<u64>>,
    now_ms: u64,
) -> Result<Option<Vec<String>>, &'static str> {
    let waiting = match step_sent_at_ms {
        None => false,
        Some(Some(at)) => now_ms.saturating_sub(at) <= WAITING_LONG_MS,
        Some(None) => true,
    };
    match (listed_names.is_empty(), waiting) {
        (false, _) => Ok(Some(listed_names)),
        (true, true) => Err(route::STILL_BEING_ADDED),
        (true, false) => Ok(None),
    }
}

/// Declined, no step in the permissions, and Hyperliquid still lists the operator: Orbit stops
/// using it and offers the removal.
/// Why Orbit's Hyperliquid key couldn't be made or checked: Hyperliquid didn't answer.
pub(crate) const HL_BUSY: &str = "Hyperliquid is busy right now";

/// For the owner: Orbit's Hyperliquid key couldn't be made, so nothing was prepared.
pub(crate) fn key_not_made(why: &str) -> String {
    if why == HL_BUSY {
        "Hyperliquid is busy right now, so nothing was prepared. Try again.".to_owned()
    } else {
        format!(
            "Orbit couldn't create its Hyperliquid key on this computer, so nothing was prepared. Try again. ({})",
            crate::redact::scrub(why)
        )
    }
}

/// A registration that can clear a decline: prepared while the decline was saved, for this Safe,
/// and registering one of Orbit's own wallets.
pub(crate) fn registration_lifts_decline(
    artifact: &route::Artifact,
    safe: Address,
    orbit: &[Address],
) -> bool {
    // The saved labels (after_decline, signers) only narrow the search: what the Safe executed
    // is read from the batch's own calls, which the outcome check hashes.
    artifact.after_decline
        && artifact.safe == safe
        && artifact.preimage.safe == safe
        && route::registered_wallets(&artifact.preimage)
            .is_some_and(|w| w.iter().any(|a| orbit.contains(a)))
}

/// Issue 199 (prototype): an executed re-add of Orbit's key stands in for the owner's resume
/// signature only when every condition holds. The stop must still be the one this removal engaged
/// (a person's stop, the orders alert or the decline safety net is never lifted here); the re-add
/// must come after the removal (prepared later and at a higher Safe nonce than the removal's own
/// batch; a removal without one, such as one carried by the permissions root, is never lifted); its own calls must register one of Orbit's wallets for this Safe; and the orders check
/// must have no open alert and a readable record, since resuming would otherwise acknowledge it;
/// and the removal must be at most `READD_LIFT_MAX_AGE_MS` old.
/// How long after a removal its stop can still be lifted by a re-add; after that only the owner's
/// resume lifts it. Placeholder value for the prototype: the owner sets it.
pub(crate) const READD_LIFT_MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Issue 199 gate: whether an executed re-add may lift a removal's stop at all. `false` turns the
/// lift off, and with it the line saying so (both go through [`readd_lifts_stop`]); then only the
/// owner's own resume lifts the stop (option C). The owner decides.
pub(crate) const READD_LIFTS_STOP: bool = true;

#[allow(clippy::too_many_arguments)]
pub(crate) fn readd_lifts_stop(
    cause: Option<&str>,
    removal: &route::Removal,
    readd: &route::Artifact,
    safe: Address,
    orbit: &[Address],
    alert_open: bool,
    record_readable: bool,
    now_ms: u64,
) -> bool {
    readd_lifts_stop_gated(
        READD_LIFTS_STOP,
        cause,
        removal,
        readd,
        safe,
        orbit,
        alert_open,
        record_readable,
        now_ms,
    )
}

/// [`readd_lifts_stop`] with the gate given; `false` never lifts.
#[allow(clippy::too_many_arguments)]
pub(crate) fn readd_lifts_stop_gated(
    gate: bool,
    cause: Option<&str>,
    removal: &route::Removal,
    readd: &route::Artifact,
    safe: Address,
    orbit: &[Address],
    alert_open: bool,
    record_readable: bool,
    now_ms: u64,
) -> bool {
    // Only a batch whose signed description said it also lets Orbit use its key again (F1).
    if !gate || !readd.resumes_line {
        return false;
    }
    let recent = now_ms.saturating_sub(removal.created_at_ms) <= READD_LIFT_MAX_AGE_MS;
    let removal_stop =
        cause == Some(crate::hl_agent::removal_cause(removal.created_at_ms).as_str());
    let after_removal = readd.created_at_ms > removal.created_at_ms
        && removal
            .batch
            .as_ref()
            .is_some_and(|b| readd.preimage.nonce > b.preimage.nonce);
    removal_stop
        && removal.safe == safe
        && after_removal
        && readd.safe == safe
        && readd.preimage.safe == safe
        && route::registered_wallets(&readd.preimage)
            .is_some_and(|w| w.iter().any(|a| orbit.contains(a)))
        && !alert_open
        && record_readable
        && recent
}

pub(crate) fn declined_still_listed(
    declined: bool,
    operator_listed: bool,
    live_step: bool,
) -> bool {
    declined && operator_listed && !live_step
}

/// Whether one of Orbit's wallets Hyperliquid lists now was first seen at or after the owner's
/// "without Orbit's signer" choice was saved. Only such a key stops Orbit's use of its signer: a
/// key that was already registered when the owner declined keeps working, with the status naming
/// the removal. Anything Orbit can't place before the decline counts as after (fail closed): a
/// decline without its time, a wallet with no first-seen record.
pub(crate) fn listed_since_decline(
    seen: &route::Seen,
    listed_orbit: &[Address],
    declined_at_ms: Option<u64>,
) -> bool {
    let Some(at) = declined_at_ms else {
        return true;
    };
    listed_orbit.iter().any(|a| {
        seen.agents
            .get(a)
            .is_none_or(|s| s.first_seen_ms == 0 || s.first_seen_ms >= at)
    })
}

/// The batch's Transaction Builder file again with another description. The calls are the same, so
/// the transaction the owners sign is the same; that is checked, never assumed.
fn described_again(
    a: &route::Artifact,
    calls: &[crate::owner_tx::ValueCall],
    id: &str,
    description: &str,
) -> Result<String, String> {
    let (batch, _) = crate::owner_tx::build_value_batch(
        id,
        description,
        a.chain_id,
        a.safe,
        a.created_at_ms,
        calls,
    )
    .map_err(|e| e.to_string())?;
    let preimage = crate::owner::core_hype_top_up::preimage_from_batch(
        a.safe,
        a.chain_id,
        a.preimage.nonce,
        &batch,
    )?;
    if crate::onboard::batch_show::digest(&preimage)? != a.safe_tx_hash {
        return Err("the batch changed while adding its description; nothing was prepared".into());
    }
    serde_json::to_string(&batch).map_err(|e| e.to_string())
}

/// Issue 199, the cheap pass for one re-add batch: the stop still carries the cause of an executed
/// removal, and [`readd_lifts_stop`] holds with no orders alert assumed. Both the lift and the Y1
/// line start here, so the line never shows without the lift, nor the reverse. Returns the stop's
/// cause and the removal.
pub(crate) fn readd_would_lift(
    state: &std::path::Path,
    machine: &str,
    safe: Address,
    readd: &route::Artifact,
    orbit: &[Address],
    now_ms: u64,
) -> Option<(String, route::Removal)> {
    readd_would_lift_gated(READD_LIFTS_STOP, state, machine, safe, readd, orbit, now_ms)
}

/// [`readd_would_lift`] with the gate given.
pub(crate) fn readd_would_lift_gated(
    gate: bool,
    state: &std::path::Path,
    machine: &str,
    safe: Address,
    readd: &route::Artifact,
    orbit: &[Address],
    now_ms: u64,
) -> Option<(String, route::Removal)> {
    let cause = crate::hl_agent::LocalStop::for_safe(state, safe).cause()?;
    let removal = route::load_removal(state, machine)?;
    if !removal_seen_executed(state, machine, &removal) {
        return None;
    }
    readd_lifts_stop_gated(
        gate,
        Some(&cause),
        &removal,
        readd,
        safe,
        orbit,
        false,
        true,
        now_ms,
    )
    .then_some((cause, removal))
}

/// Was an execution recorded for this removal (at or after it was prepared)?
pub(super) fn removal_seen_executed(
    state: &std::path::Path,
    machine: &str,
    removal: &route::Removal,
) -> bool {
    route::load_seen(state, machine)
        .removed
        .get(&removal.operator)
        .is_some_and(|at| *at >= removal.created_at_ms)
}

/// The owner sentence after a removal ran. "Removed" only once Hyperliquid's list (read, not
/// failed) no longer shows Orbit's wallet; still listed after execution says so plainly. `None`: no
/// change.
pub(crate) fn removal_summary(
    removal_state: &str,
    replaced_names: bool,
    list_read: bool,
    operator_listed: bool,
) -> Option<&'static str> {
    if removal_state == "stale" {
        return Some(route::REMOVAL_STALE);
    }
    // Moved past and Orbit's signer still listed: say so; not listed, nothing is left to remove
    // and the usual state stands.
    if removal_state == "superseded" {
        return (list_read && operator_listed).then_some(route::REMOVAL_SUPERSEDED);
    }
    if removal_state != "executed" || !list_read {
        return None;
    }
    if operator_listed {
        Some(route::REMOVAL_STILL_LISTED)
    } else if replaced_names {
        Some(route::REMOVED)
    } else {
        None
    }
}

/// Applies the owner sentence after an executed removal. Once Hyperliquid no longer lists
/// Orbit's wallet ([`route::REMOVED`]), Orbit's earlier registration no longer waits to be listed:
/// its rows leave the answer, and the state reads `stopped`. An owner wallet that is still
/// registered, or still being registered, keeps its own state.
pub(crate) fn with_removal(
    decided: (String, Vec<Value>, String),
    sentence: &'static str,
    operator: Address,
) -> (String, Vec<Value>, String) {
    let (mut state, mut signers, _) = decided;
    if sentence == route::REMOVED {
        signers.retain(|r| {
            r["address"]
                .as_str()
                .and_then(|a| a.parse::<Address>().ok())
                != Some(operator)
        });
        let others_waiting = signers
            .iter()
            .any(|r| r["state"] == "approved_waiting" || r["state"] == "registering");
        if !others_waiting
            && matches!(
                state.as_str(),
                "approved_waiting" | "registering" | "not_registered"
            )
        {
            state = "stopped".to_owned();
        }
    }
    (state, signers, sentence.to_owned())
}

/// The agent's instruction when a removal record that approved 0x…dEaD must be prepared again:
/// one never executed (`stale`), or one executed while Hyperliquid still lists Orbit's signer.
/// `None`: nothing to redo.
pub(crate) fn removal_redo(
    removal_state: &str,
    current: bool,
    list_read: bool,
    operator_listed: bool,
) -> Option<&'static str> {
    match removal_state {
        "stale" => Some(
            "The removal prepared earlier was made by an older Orbit and would not remove the signer at Hyperliquid. Don't give it to the owner; call prepare_hyperliquid_signer_removal to prepare it again.",
        ),
        "superseded" if list_read && operator_listed => Some(
            "The removal prepared earlier can't run any more: the Safe has moved past it. Don't give it to the owner; call prepare_hyperliquid_signer_removal to prepare it again.",
        ),
        "executed" if !current && list_read && operator_listed => Some(
            "The removal the owner approved was made by an older Orbit and didn't take effect at Hyperliquid. Call prepare_hyperliquid_signer_removal to prepare it again; one more approval removes the signer.",
        ),
        _ => None,
    }
}

/// The status of a recorded batch from what the chain says about it. The finalize-setup
/// vocabulary, except that an outcome Orbit cannot read is `stale`: the Safe's nonce has moved
/// past the batch, so it can never run.
///
/// This may invite a new batch although `Observed::Unknown` must never unlock a replacement: a
/// signer registration's only effect is that Hyperliquid lists the wallet, and
/// `prepare_hyperliquid_signer` refuses any wallet Hyperliquid already lists or has removed, so
/// the worst case is one redundant batch, never a wrong or a second authority.
pub(crate) fn signer_batch_status(observed: &super::finalize_setup::Observed) -> &'static str {
    match super::finalize_setup::owner_batch_settled_status(observed) {
        "unknown" => "stale",
        other => other,
    }
}

/// Hyperliquid's list (read, not failed) already shows every wallet the batch registers, so what
/// became of the batch changes nothing the status says, and the Safe's history is not read.
pub(crate) fn batch_fully_listed(
    batch: &route::Artifact,
    listed: Option<&[route::Signer]>,
) -> bool {
    // A batch with no wallets proves nothing listed.
    !batch.signers.is_empty()
        && listed.is_some_and(|l| {
            batch
                .signers
                .iter()
                .all(|s| l.iter().any(|x| x.address == s.address))
        })
}

/// A batch the Safe has moved past without Hyperliquid listing its wallets can't be used any
/// more. The plain sentence for a status that would otherwise only say "no signer yet".
pub(crate) fn stale_batch_summary(
    batch_status: &str,
    state: &str,
    step_pending: bool,
) -> Option<&'static str> {
    // While Orbit's own signer step is still pending, `next` is the step's tool
    // (run_activation_steps) and prepare would refuse the operator, so the owner is never
    // told to approve a new registration.
    (matches!(batch_status, "stale" | "superseded" | "reverted")
        && state == "not_registered"
        && !step_pending)
        .then_some(route::REGISTRATION_STALE)
}

/// What the activation ledger says about Orbit's signer step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepFacts {
    pub status: crate::activation::store::Status,
    /// When the runner recorded the send.
    pub sent_at_ms: Option<u64>,
    /// The Safe had no Hyperliquid account at the block before the send landed, so Hyperliquid
    /// dropped it.
    pub ignored_for_no_account: bool,
}

/// A `sent` step reads like an executed owner batch for Orbit's operator: `approved_waiting`,
/// then `registered` only once Hyperliquid lists it. Applied after [`decide_with`]; only
/// Hyperliquid's list ever says "registered".
pub(crate) fn with_step(
    decided: (String, Vec<Value>, String),
    step: Option<&StepFacts>,
    operator: Option<Address>,
    listed: Option<&[route::Signer]>,
    now_ms: u64,
) -> (String, Vec<Value>, String) {
    use crate::activation::store::Status;
    let (state, mut signers, summary) = decided;
    let (Some(step), Some(operator)) = (step, operator) else {
        return (state, signers, summary);
    };
    let operator_listed = listed.is_some_and(|l| l.iter().any(|s| s.address == operator));
    if state == "registered" && operator_listed {
        let owner_listed = signers
            .iter()
            .any(|r| r["owner"] == true && r["state"] == "registered");
        let summary = if owner_listed {
            summary
        } else {
            route::STEP_ACTIVE.to_owned()
        };
        return (state, signers, summary);
    }
    if state != "not_registered" {
        return (state, signers, summary);
    }
    let sentence = match step.status {
        Status::Sent if step.ignored_for_no_account => route::STEP_WAITING_DEPOSIT,
        Status::Sent
            if step
                .sent_at_ms
                .is_some_and(|at| now_ms.saturating_sub(at) > WAITING_LONG_MS) =>
        {
            route::STEP_NOT_CONFIRMED
        }
        Status::Sent => route::STEP_SENT,
        Status::WaitingForPrecondition => route::STEP_WAITING_DEPOSIT,
        Status::WaitingForGas | Status::Failed => return (state, signers, summary),
    };
    signers.push(json!({"address": operator, "name": route::OPERATOR_NAME, "owner": false, "state": "approved_waiting"}));
    ("approved_waiting".to_owned(), signers, sentence.to_owned())
}

impl Service {
    /// DIA-3417: Orbit's wallets that may be a Safe's Hyperliquid agent: its separate Hyperliquid
    /// keys (once made) and, from before 0.1.16, the operator.
    pub(crate) fn orbit_hl_wallets(&self, cfg: &crate::settings::MachineConfig) -> Vec<Address> {
        crate::hl_key::keys(&self.settings().state_dir(), cfg.safe)
            .into_iter()
            .chain(cfg.read_operator(self.signer_operator()))
            .fold(Vec::new(), |mut out, a| {
                if !out.contains(&a) {
                    out.push(a);
                }
                out
            })
    }

    /// DIA-3417: which of Orbit's wallets acts for this Safe on Hyperliquid
    /// ([`crate::hl_key::identity`]). `listed`: Hyperliquid's list of the Safe's agents, when read.
    pub(crate) fn hl_identity(
        &self,
        cfg: &crate::settings::MachineConfig,
        listed: Option<&[crate::reads::hypercore::ExtraAgent]>,
    ) -> Option<crate::hl_key::Identity> {
        crate::hl_key::identity(
            &crate::hl_key::keys(&self.settings().state_dir(), cfg.safe),
            cfg.read_operator(self.signer_operator()),
            listed,
        )
    }

    /// DIA-3417: the Safe's own Hyperliquid key as a signer step in new permissions names it, created
    /// the first time. Never the operator, never another Safe's key, and never one Hyperliquid would
    /// not take again ([`crate::hl_key_life::spent_for_step`]).
    pub(crate) async fn step_hl_key(
        &self,
        machine: &str,
        safe: Address,
    ) -> Result<Address, String> {
        let listed = crate::reads::hypercore::extra_agents(safe)
            .await
            .ok()
            .map(|(agents, _)| agents);
        self.step_hl_key_from(machine, safe, listed.as_deref())
    }

    /// [`Self::step_hl_key`] with Hyperliquid's list already read (`None`: it couldn't be).
    pub(crate) fn step_hl_key_from(
        &self,
        machine: &str,
        safe: Address,
        listed: Option<&[crate::reads::hypercore::ExtraAgent]>,
    ) -> Result<Address, String> {
        let state = self.settings().state_dir();
        let now_ms = crate::reads::hypercore::now();
        if let Some(listed) = listed {
            route::observe_agents(&state, machine, safe, listed, now_ms)?;
            // One that works stays the one to name, also while a replacement waits for the owner:
            // only the replacement's own approval switches keys.
            let working = self.working_own_key(machine, safe, listed);
            if let Some(key) = working {
                return Ok(key);
            }
        }
        let used = crate::hl_key::once_listed(&state, safe);
        let seen = route::load_seen(&state, machine);
        // Only the list says whether a key that was listed before still works. Without it the step
        // could name one that is used up, and the owner would approve a step that does nothing.
        if listed.is_none()
            && let Some(key) = crate::hl_key::current(&state, safe)
            && self.key_once_listed(machine, safe, &[key])
        {
            return Err(HL_BUSY.into());
        }
        let spent = crate::hl_key_life::spent_for_step(&used, listed, &seen, now_ms);
        self.fresh_hl_key(safe, &spent)
    }

    /// [`crate::hl_key::ensure_fresh`] for one Safe.
    fn fresh_hl_key(&self, safe: Address, spent: &[Address]) -> Result<Address, String> {
        let settings = self.settings();
        crate::hl_key::ensure_fresh(&settings.state_dir(), safe, &settings.config_path(), spent)
    }

    /// DIA-3417: the signer for `identity`, checked to hold exactly that address: the separate key,
    /// or the operator for a registration from before 0.1.16.
    pub(crate) async fn hl_signer(
        &self,
        safe: Address,
        identity: crate::hl_key::Identity,
    ) -> Result<Box<dyn alloy::signers::Signer + Send + Sync>, String> {
        let settings = self.settings();
        let config = if identity.legacy_operator {
            settings.signer.clone()
        } else {
            crate::hl_key::signer_config(&settings.state_dir(), safe, identity.address)
                .ok_or("Orbit has no Hyperliquid key set up here for this Safe, so it cannot act itself. Nothing was sent.")?
        };
        let signer = crate::chain::signer::build_hash_signer(&config, settings.mcp.dev_mode)
            .await
            .map_err(|e| crate::redact::scrub(&e.to_string()))?
            .ok_or("Orbit has no Hyperliquid key set up here, so it cannot act itself. Nothing was sent.")?;
        if alloy::signers::Signer::address(signer.as_ref()) != identity.address {
            return Err("Orbit's Hyperliquid key does not hold the address Hyperliquid lists for it, so it cannot act as the registered signer. Nothing was sent.".into());
        }
        Ok(signer)
    }
}

impl Service {
    fn signer_identity(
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
        Ok(cfg)
    }

    async fn signer_owners(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> Result<(Vec<Address>, u64), McpError> {
        // The recorded owners, after the chain agreed.
        crate::owner::owner_pin_gate::recorded_set_for(&self.pipeline(), cfg)
            .await
            .map_err(|r| {
                err(r.fields("this Safe")["explanation"]
                    .as_str()
                    .unwrap_or("Safe owner wallets could not be read")
                    .to_string())
            })
    }

    /// The Safe's Core account existence at one pinned block (the head when
    /// `block` is `None`), through the same-block failover reader. `None`
    /// means it could not be read.
    async fn core_account_exists(
        &self,
        cfg: &crate::settings::MachineConfig,
        block: Option<u64>,
    ) -> Option<bool> {
        use alloy::sol_types::SolValue;
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).ok()?;
        let block = match block {
            Some(b) => b,
            None => provider.get_block_number().await.ok()?,
        };
        let state_dir = self.settings().state_dir();
        let ep = crate::reads::pinned_call::PinnedEndpoints {
            primary: provider,
            urls: providers.endpoints(&cfg.chain).unwrap_or(&[]),
            cooldown_dir: Some(&state_dir),
        };
        let raw = crate::reads::pinned_call::pinned_call(
            &ep,
            CORE_USER_EXISTS,
            alloy::primitives::Bytes::from(cfg.safe.abi_encode()),
            block,
        )
        .await
        .ok()?;
        bool::abi_decode(&raw).ok()
    }

    /// Whether this batch can still run: the Safe's nonce hasn't reached past it. One read, no history.
    async fn signer_batch_waiting(
        &self,
        cfg: &crate::settings::MachineConfig,
        artifact: &route::Artifact,
    ) -> Result<bool, McpError> {
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let nonce = SignerSafe::new(cfg.safe, provider)
            .nonce()
            .call()
            .await
            .map_err(|e| err(format!("Safe nonce read failed: {e}")))?;
        Ok(nonce < U256::from(artifact.preimage.nonce) + U256::from(1))
    }

    /// Latest recorded registration and what the chain says about it:
    /// `awaiting_owner_execution`, `executed` (with the block time),
    /// `reverted`, `superseded`, or `stale` when the Safe moved past it and
    /// the outcome can't be read. Fails only when the Safe's nonce
    /// can't be read.
    async fn signer_observe(
        &self,
        cfg: &crate::settings::MachineConfig,
        artifact: &route::Artifact,
    ) -> Result<(String, Value, Option<u64>), McpError> {
        if self.signer_batch_waiting(cfg, artifact).await? {
            return Ok(("awaiting_owner_execution".into(), Value::Null, None));
        }
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?;
        let observed = super::finalize_setup::observe_owner_outcome(
            provider,
            providers.endpoints(&cfg.chain).unwrap_or_default(),
            &artifact.preimage,
            artifact.from_block,
        )
        .await?;
        // The nonce has moved past this batch, so it can never run again, whatever the history says.
        // When the history can't be read, the answer is `stale`, never an error: the status must
        // finish, and must not call a batch the Safe has moved past "waiting".
        let status = signer_batch_status(&observed);
        Ok(match (status, observed.execution()) {
            ("executed", Some(seen)) => {
                let value = serde_json::to_value(seen).map_err(err)?;
                let at = match value["block_number"].as_u64() {
                    Some(block) => provider
                        .get_block_by_number(block.into())
                        .await
                        .ok()
                        .flatten()
                        .map(|b| b.header.timestamp * 1000),
                    None => None,
                };
                ("executed".into(), value, at)
            }
            ("reverted", Some(seen)) => (
                "reverted".into(),
                serde_json::to_value(seen).map_err(err)?,
                None,
            ),
            (other, _) => (other.into(), Value::Null, None),
        })
    }

    /// Build, fork-simulate and describe one owner batch of `calls` on this
    /// route. Saves nothing.
    #[allow(clippy::too_many_arguments)]
    async fn signer_route_artifact(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        chain_id: u64,
        calls: &[crate::owner_tx::ValueCall],
        signers: Vec<route::Signer>,
        id: &str,
        description: &str,
    ) -> Result<route::Artifact, McpError> {
        let now_ms = crate::reads::hypercore::now();
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).map_err(err)?.clone();
        let nonce = SignerSafe::new(cfg.safe, provider.clone())
            .nonce()
            .call()
            .await
            .map_err(|e| err(format!("Safe nonce read failed: {e}")))?;
        let nonce = u64::try_from(nonce).map_err(|_| err("Safe nonce out of range"))?;
        let from_block = provider
            .get_block_number()
            .await
            .map_err(|e| err(format!("Block read failed: {e}")))?;
        let (batch, _) =
            crate::owner_tx::build_value_batch(id, description, chain_id, cfg.safe, now_ms, calls)
                .map_err(err)?;
        let preimage =
            crate::owner::core_hype_top_up::preimage_from_batch(cfg.safe, chain_id, nonce, &batch)
                .map_err(err)?;
        let safe_tx_hash = crate::onboard::batch_show::digest(&preimage).map_err(err)?;
        let simulation = {
            let pipeline = self.pipeline();
            let session = crate::owner_tx::sim::SafeForkSession::acquire(
                &pipeline.settings,
                &pipeline.forks,
                &cfg.chain,
                cfg.safe,
            )
            .await
            .map_err(|e| {
                err(format!(
                    "The batch couldn't be prepared. Nothing was sent. ({e})"
                ))
            })?;
            let applied = session.apply(&batch, 0).await;
            session.teardown().await;
            match applied {
                Ok(n) => {
                    format!("verified on a fork of HyperEVM: all {n} calls succeed from the Safe")
                }
                Err(e) => {
                    return Err(err(format!(
                        "The batch couldn't be prepared. Nothing was sent. ({e:?})"
                    )));
                }
            }
        };
        let artifact = route::Artifact {
            machine: machine.to_string(),
            chain: cfg.chain.clone(),
            chain_id,
            safe: cfg.safe,
            signers,
            preimage,
            safe_tx_hash,
            tx_builder_json: serde_json::to_string(&batch).map_err(err)?,
            from_block,
            created_at_ms: now_ms,
            simulation,
            replaces: None,
            after_decline: self.signer_declined(cfg),
            resumes_line: false,
        };
        Ok(artifact)
    }

    async fn signer_status_for(
        &self,
        safe: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Result<Value, McpError> {
        let route_available = crate::chain::chain_id_for(&cfg.chain) == Some(999);
        let mut body = json!({
            "route": route::ROUTE,
            "safe": safe,
            "safe_address": cfg.safe,
            "chain": cfg.chain,
            "chain_id": crate::chain::chain_id_for(&cfg.chain),
            "route_available": route_available,
            "executes": "owners",
            "safe_url": crate::kit_chain::safe_builder_url(&cfg.chain, cfg.safe),
            "import_hint": "Import the batch file in your Safe app's Transaction Builder, review the calls, then approve and execute it.",
            "default_name": route::DEFAULT_NAME,
            "consent_second_line": route::CONSENT_SECOND_LINE,
        });
        if !route_available {
            body["state"] = json!("unavailable");
            body["summary"] = json!(format!(
                "Hyperliquid signers apply to HyperEVM Safes; this Safe is on {}.",
                crate::kit_chain::display_name(&cfg.chain)
            ));
            return Ok(body);
        }
        let (owners, threshold) = self.signer_owners(cfg).await?;
        body["owners"] = json!(owners);
        body["threshold"] = json!(threshold);
        let now_ms = crate::reads::hypercore::now();
        let state_dir = self.settings().state_dir();
        let mut agents_seen = None;
        let listed = match crate::reads::hypercore::extra_agents(cfg.safe).await {
            Ok((agents, at)) => {
                agents_seen = Some(agents.clone());
                // The zero address a removal approves is no one's signer. The read already
                // refuses a zero row; this keeps it out even so.
                let signers: Vec<route::Signer> = agents
                    .iter()
                    .filter(|a| a.address != route::REMOVED_AGENT)
                    .map(|a| route::Signer {
                        address: a.address,
                        name: a.name.clone(),
                    })
                    .collect();
                // The answer comes from the list just read, whether or not it could be recorded.
                let gone = route::observe_agents(&state_dir, safe, cfg.safe, &agents, now_ms)
                    .unwrap_or_else(|why| {
                        tracing::warn!(%why, "Hyperliquid's list of signers could not be recorded");
                        route::deregistered(&route::load_seen(&state_dir, safe), &signers)
                    });
                body["hyperliquid"] =
                    json!({"source": "fresh", "observed_at_ms": at, "agents": agents});
                body["deregistered"] = json!(gone);
                Some(signers)
            }
            Err(reason) => {
                body["hyperliquid"] =
                    json!({"source": "unavailable", "reason": reason, "agents": []});
                body["deregistered"] = json!(route::deregistered(
                    &route::load_seen(&state_dir, safe),
                    &[]
                ));
                None
            }
        };
        let latest = route::load_all(&state_dir, safe).into_iter().next();
        let mut observed = None;
        if let Some(latest) = &latest {
            // Hyperliquid already lists every wallet in the batch, so its outcome changes nothing
            // here: only whether it can still run is read (one call), never the Safe's history.
            let (status, execution, at) = if batch_fully_listed(latest, listed.as_deref()) {
                if self.signer_batch_waiting(cfg, latest).await? {
                    ("awaiting_owner_execution".to_owned(), Value::Null, None)
                } else {
                    ("listed".to_owned(), Value::Null, None)
                }
            } else {
                self.signer_observe(cfg, latest).await?
            };
            let lifts = readd_would_lift(
                &state_dir,
                safe,
                cfg.safe,
                latest,
                &self.orbit_hl_wallets(cfg),
                crate::reads::hypercore::now(),
            )
            .is_some();
            body["batch"] = batch_view(latest, lifts);
            body["batch_status"] = json!(status);
            body["execution"] = execution;
            observed = Some((status, at));
        } else {
            body["batch"] = Value::Null;
            body["batch_status"] = json!("none");
        }
        let unlisted = latest.as_ref().is_some_and(|a| {
            a.signers.iter().any(|s| {
                !listed
                    .as_deref()
                    .is_some_and(|l| l.iter().any(|x| x.address == s.address))
            })
        });
        let ignored_for_no_account = match (
            observed.as_ref(),
            body["execution"]["block_number"].as_u64(),
        ) {
            // Hyperliquid processes the action only if the account existed before the block was
            // built: the state after block M−1.
            (Some((status, _)), Some(block)) if status == "executed" && unlisted => {
                self.core_account_exists(cfg, Some(account_check_block(block)))
                    .await
                    == Some(false)
            }
            _ => false,
        };
        // DIA-3417: Orbit's signer is its separate Hyperliquid key, or the operator where it alone
        // is registered (before 0.1.16).
        let identity = self.hl_identity(cfg, agents_seen.as_deref());
        let operator = identity.map(|i| i.address);
        let module_operator = cfg.read_operator(self.signer_operator());
        let operator_is_agent = agents_seen
            .as_deref()
            .is_some_and(|l| crate::hl_key::operator_is_agent(module_operator, l));
        body["orbit_signer"] = json!(operator);
        body["operator_is_hyperliquid_agent"] = match &agents_seen {
            Some(_) => json!(operator_is_agent),
            None => Value::Null,
        };
        if operator_is_agent {
            body["switch"] = json!({
                "line": crate::hl_key::SWITCH_LINE,
                "note": crate::hl_key::LEGACY_OPERATOR_NOTE,
            });
        }
        // DIA-3417: the check for orders Orbit didn't send, the owner's "I also trade this
        // account myself", and the alert or notice the owner page shows.
        if let Ok(mut watch) = self.hl_watch_view(safe) {
            watch["switch"] = Value::Null;
            if let Some(alert) = crate::hl_monitor::load_watch(&state_dir, cfg.safe)
                .filter(|w| !w.foreign.is_empty())
            {
                watch["alert"]["sentence"] =
                    json!(crate::hl_monitor::sentence(alert.foreign.len()));
                watch["alert"]["next"] = json!(crate::hl_monitor::ALERT_REMEDY);
            }
            body["order_check"] = watch;
        }
        let lapsed = match &agents_seen {
            Some(agents) => crate::hl_agent::signer_view(agents, &owners, operator, now_ms).lapsed,
            None => vec![],
        };
        // A prepared removal, read only (the write paths settle it).
        let removal = self.signer_removal_state(safe, cfg).await;
        let removal_executed = removal.as_ref().is_some_and(|(s, _)| *s == "executed");
        let operator_listed = operator.is_some_and(|op| {
            listed
                .as_deref()
                .is_some_and(|l| l.iter().any(|s| s.address == op))
        });
        let declined = self.signer_declined(cfg);
        // Declined, dropped from the permissions, still listed.
        let declined_still_listed =
            declined_still_listed(declined, operator_listed, self.live_signer_step(safe));
        // An executed removal, or a declined signer first listed after the decline, stops
        // Orbit's use of its signer, whether or not a write path has recorded the stop yet. A key
        // that was already registered when the owner declined only gets the removal offer.
        let declined_new_key = declined_still_listed
            && self.declined_key_listed_since(safe, cfg.safe, operator.into_iter().collect());
        let stopped = removal_executed
            || declined_new_key
            || crate::hl_agent::LocalStop::for_safe(&state_dir, cfg.safe).engaged();
        // How long Orbit's key still works, and a replacement under way. Said only from a list that
        // was read.
        if let Some(agents) = &agents_seen {
            let seen = route::load_seen(&state_dir, safe);
            let replacement = latest
                .as_ref()
                .filter(|a| a.safe == cfg.safe)
                .and_then(|a| a.replaces.as_ref())
                .zip(observed.as_ref())
                .filter(|_| !ignored_for_no_account)
                .and_then(|(replaces, (status, at))| {
                    crate::hl_key_life::replacement(
                        replaces,
                        status,
                        *at,
                        agents,
                        seen.agents.get(&replaces.key).map(|s| s.first_seen_ms),
                        now_ms,
                        WAITING_LONG_MS,
                    )
                });
            let life = crate::hl_key_life::told_about(&self.orbit_hl_wallets(cfg), agents, &seen)
                .map_or(crate::hl_key_life::KeyLife::Never, |address| {
                    let before = seen.agents.get(&address);
                    crate::hl_key_life::key_life(
                        address,
                        agents,
                        before.is_some(),
                        before.and_then(|s| s.valid_until_ms),
                        now_ms,
                    )
                });
            // An owner who stopped, removed or declined Orbit's signer isn't asked to renew it.
            let quiet = stopped || declined;
            body["key_life"] = json!({
                "state": life.code(),
                "notice": life.owner_notice().filter(|_| !quiet),
            });
            if let Some(line) = life
                .agent_line()
                .filter(|_| !quiet && replacement.is_none())
            {
                body["key_life"]["note"] = json!(line);
            }
            body["key_replacement"] = match replacement {
                Some((state, text)) => json!({"state": state, "text": text}),
                None => Value::Null,
            };
        }
        let standing = Standing {
            lapsed,
            operator,
            stopped,
            everyone: false,
            step_approved: !stopped && !declined && self.live_signer_step(safe),
        };
        let decided = decide_with(
            listed.as_deref(),
            &owners,
            latest
                .as_ref()
                .zip(observed.as_ref())
                .map(|(a, (s, at))| (a, s.as_str(), *at)),
            now_ms,
            ignored_for_no_account,
            &standing,
        );
        // Orbit's own signer step, from the activation ledger: only a step of the live
        // permissions whose effect isn't confirmed yet.
        let step = if removal_executed || declined || removal.is_some() {
            None
        } else {
            // A step naming a key the Safe has replaced since can't run, so nothing waits on it.
            let current = crate::hl_key::current(&state_dir, cfg.safe);
            self.signer_step(safe, cfg)
                .await
                .filter(|(facts, _, named)| {
                    // One that was sent and took effect, or still may, is told whatever it names.
                    (facts.status == crate::activation::store::Status::Sent
                        && !facts.ignored_for_no_account)
                        || (named.is_some() && *named == current)
                })
        };
        let (mut state, mut signers, mut summary) = with_step(
            decided,
            step.as_ref().map(|(facts, _, _)| facts),
            // The wallet the step names: Orbit's separate key, or the operator in an older one.
            step.as_ref()
                .and_then(|(_, _, named)| *named)
                .or(module_operator),
            listed.as_deref(),
            now_ms,
        );
        if let Some(sentence) = stale_batch_summary(
            body["batch_status"].as_str().unwrap_or(""),
            &state,
            step.is_some(),
        ) {
            summary = sentence.to_owned();
        }
        if let Some((removal_state, removal)) = &removal {
            if let Some(sentence) = removal_summary(
                removal_state,
                !removal.names.is_empty(),
                listed.is_some(),
                operator_listed,
            ) {
                (state, signers, summary) =
                    with_removal((state, signers, summary), sentence, removal.operator);
            }
            body["removal"] = json!({"state": removal_state, "names": removal.names});
            if let Some(message) = removal_redo(
                removal_state,
                route::removal_is_current(removal),
                listed.is_some(),
                operator_listed,
            ) {
                // A removal that approved 0x…dEaD doesn't take effect at Hyperliquid.
                // Prepare it again; never hand the old batch on.
                if *removal_state == "executed" {
                    summary = route::REMOVAL_REDO.to_owned();
                }
                body["next"] = json!("prepare_hyperliquid_signer_removal");
                body["message"] = json!(message);
            }
        }
        if state == "not_registered"
            && crate::perp_markets::load(&state_dir, cfg.safe)
                .ok()
                .flatten()
                .is_some_and(|d| d.without_signer)
            && body["removal"].is_null()
        {
            // From what the Safe signed. A decline the Safe hasn't approved leaves the step in
            // the permissions, held.
            summary = if self.live_signer_step(safe) {
                route::DECLINE_NOT_APPROVED
            } else {
                route::DECLINED
            }
            .to_owned();
        }
        if declined_still_listed && body["removal"].is_null() {
            summary = if declined_new_key {
                route::DECLINED_STILL_LISTED
            } else {
                route::DECLINED_STILL_REGISTERED
            }
            .to_owned();
            body["next"] = json!("prepare_hyperliquid_signer_removal");
        } else if removal.is_none()
            && (state == "not_registered"
                || (state == "approved_waiting"
                    && step
                        .as_ref()
                        .is_some_and(|(f, _, _)| f.ignored_for_no_account)))
        {
            body["next"] = json!(
                self.activation_next(safe, crate::perp_markets::SIGNER_KEY)
                    .await
                    .unwrap_or("prepare_hyperliquid_signer")
            );
        }
        // What this status means for stop-losses (#390): without Orbit's key on Hyperliquid none is
        // placed, and the ones given with orders wait for it.
        if state == "not_registered" || state == "expired" {
            let waiting = crate::tools::perp_stops::waiting_for_key(&state_dir, cfg.safe);
            body["stop_losses"] = json!(crate::tools::perp_stops::key_status_stop_line(
                state == "expired",
                waiting
            ));
        }
        body["state"] = json!(state);
        body["signers"] = json!(signers);
        body["summary"] = json!(summary);
        Ok(body)
    }

    /// What a "not registered" answer says instead of the default: the declined choice in plain
    /// words, or the step the owner already approved (`run_activation_steps`) while it can still
    /// run. `(None, None)` keeps the default (`prepare_hyperliquid_signer`).
    pub(crate) async fn signer_not_registered(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> (Option<String>, Option<String>) {
        let state = self.settings().state_dir();
        if crate::perp_markets::load(&state, cfg.safe)
            .ok()
            .flatten()
            .is_some_and(|d| crate::perp_markets::declined(&d))
        {
            // Worded from what the Safe signed.
            let sentence = if self.live_signer_step(machine) {
                route::DECLINE_NOT_APPROVED
            } else {
                route::DECLINED
            };
            return (
                Some(sentence.into()),
                Some("Nothing to do unless the owner wants Orbit's signer: prepare_hyperliquid_signer with Orbit's operator wallet adds it in one small approval.".into()),
            );
        }
        match self
            .activation_next(machine, crate::perp_markets::SIGNER_KEY)
            .await
        {
            Some(tool) => (
                None,
                Some(format!(
                    "{tool} adds Orbit's signer with the approval the owner already gave; nothing needs signing."
                )),
            ),
            None => (None, None),
        }
    }

    /// Why a stopped signer can't act, from Hyperliquid's list of this Safe's signers
    /// ([`crate::hl_agent::stop_cause`]).
    pub(crate) async fn stop_cause(
        &self,
        cfg: &crate::settings::MachineConfig,
    ) -> crate::hl_agent::StopCause {
        let agents = crate::reads::hypercore::extra_agents(cfg.safe)
            .await
            .ok()
            .map(|(a, _)| a);
        crate::hl_agent::stop_cause(
            agents.as_deref(),
            self.hl_identity(cfg, agents.as_deref()).map(|i| i.address),
            crate::reads::hypercore::now(),
        )
    }

    /// The same, applied to a protective-orders refusal answer.
    pub(crate) async fn signer_refusal_json(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        mut answer: Value,
    ) -> Value {
        // A stop whose real cause is a signer Hyperliquid no longer lists says so, and names
        // the step that helps.
        if answer["state"] == "stopped" {
            if self.stop_cause(cfg).await == crate::hl_agent::StopCause::NotRegistered {
                answer["state"] = json!("signer_not_registered");
                answer["in_words"] = json!(crate::hl_agent::NOT_REGISTERED_SENTENCE);
                answer["next"] = json!(crate::hl_agent::REGISTER_AGAIN_NEXT);
            }
            return answer;
        }
        if answer["state"] != "signer_not_registered" {
            return answer;
        }
        let (sentence, next) = self.signer_not_registered(machine, cfg).await;
        if let Some(sentence) = sentence {
            answer["in_words"] = json!(sentence);
        }
        if let Some(next) = next {
            answer["next"] = json!(next);
        }
        answer
    }

    /// The record of Orbit's signer step in the LIVE permissions, when its
    /// effect isn't confirmed yet, with what the status needs from it and the
    /// wallet of Orbit's the step names. A record of a leaf the live root no
    /// longer carries is history.
    async fn signer_step(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<(StepFacts, crate::activation::store::Record, Option<Address>)> {
        let state = self.settings().state_dir();
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let orbit = self.orbit_hl_wallets(cfg);
        let (digest, named) = {
            let libs = self.libraries();
            let lib = libs.get(machine)?;
            crate::activation::candidates(&installed, 999, lib)
                .into_iter()
                .find_map(|c| match c {
                    crate::activation::Candidate::Live {
                        declared,
                        digest,
                        action,
                        ..
                    } if crate::perp_markets::is_template_package(&declared.package_id)
                        && declared.instruction_key == crate::perp_markets::SIGNER_KEY =>
                    {
                        let named = orbit
                            .iter()
                            .copied()
                            .find(|w| crate::activation::leaf_names(action, *w));
                        Some((digest, named))
                    }
                    _ => None,
                })?
        };
        let record = crate::activation::store::load(&state, cfg.safe, 999, digest)
            .ok()
            .flatten()
            .filter(|r| r.effect_confirmed_at_ms.is_none())?;
        let ignored_for_no_account = match (record.status, record.block) {
            (crate::activation::store::Status::Sent, Some(m)) => {
                self.core_account_exists(cfg, Some(account_check_block(m)))
                    .await
                    == Some(false)
            }
            _ => false,
        };
        Some((
            StepFacts {
                status: record.status,
                sent_at_ms: (record.status == crate::activation::store::Status::Sent)
                    .then_some(record.updated_at_ms),
                ignored_for_no_account,
            },
            record,
            named,
        ))
    }

    /// Where a prepared removal stands (`awaiting_owner_execution` | `executed` | `superseded`
    /// (the Safe moved past it) | `stale`), with the record. Reads only. `stale`: an unexecuted
    /// record whose batch doesn't remove the signer at Hyperliquid; it is never handed to the owner.
    async fn signer_removal_state(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> Option<(&'static str, route::Removal)> {
        let state_dir = self.settings().state_dir();
        let removal = route::load_removal(&state_dir, machine)?;
        if removal.safe != cfg.safe {
            return None;
        }
        // Seen executed once: it stays executed, whatever root comes later. Only for this
        // removal: an execution seen before it was prepared is an earlier one's.
        if removal_seen_executed(&state_dir, machine, &removal) {
            return Some(("executed", removal));
        }
        // A removal batch the Safe has moved past without running it (or whose outcome can't be
        // read) can never run: it is never reported as waiting.
        let mut moved_past = false;
        let executed = match (&removal.root, &removal.batch) {
            (Some(root), _) => {
                let providers = self.providers();
                let provider = providers.get(&cfg.chain).ok()?;
                crate::instructions::verify::fetch_onchain_root(&provider, cfg.module)
                    .await
                    .ok()?
                    == *root
            }
            (None, Some(batch)) => match self.signer_observe(cfg, batch).await {
                Ok((status, _, _)) => {
                    moved_past = status != "awaiting_owner_execution" && status != "executed";
                    status == "executed"
                }
                Err(_) => false,
            },
            (None, None) => false,
        };
        Some((
            if executed {
                "executed"
            } else if moved_past {
                "superseded"
            } else if route::removal_is_current(&removal) {
                "awaiting_owner_execution"
            } else {
                // Prepared with 0x…dEaD, never executed: it would not remove anything at Hyperliquid.
                "stale"
            },
            removal,
        ))
    }

    /// An executed removal, recorded: Orbit's key stops for this Safe, and every wallet the removal
    /// took off is never registered again.
    fn record_executed_removal(
        &self,
        cfg: &crate::settings::MachineConfig,
        removal: &route::Removal,
        now_ms: u64,
    ) -> Result<(), String> {
        let state_dir = self.settings().state_dir();
        crate::hl_agent::LocalStop::for_safe(&state_dir, cfg.safe)
            .engage_for_removal(removal.created_at_ms)
            .map_err(|e| e.to_string())?;
        route::record_removal(&state_dir, removal, &self.orbit_hl_wallets(cfg), now_ms)
    }

    /// What the Hyperliquid route writes, on the write paths (the runner, finalize, compose, the
    /// route's own write tools), never from the status read:
    /// - an executed removal: Orbit stops using its signer for this Safe (once; a later resume
    ///   is the owner's) and never offers that wallet again;
    /// - a sent signer step that Hyperliquid now lists: its effect is confirmed, so it leaves the
    ///   root at the next permissions update.
    pub(crate) async fn settle_signer_route(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) {
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return;
        }
        let state_dir = self.settings().state_dir();
        let now_ms = crate::reads::hypercore::now();
        if let Some(("executed", removal)) = self.signer_removal_state(machine, cfg).await
            && !removal_seen_executed(&state_dir, machine, &removal)
        {
            let _ = self.record_executed_removal(cfg, &removal, now_ms);
        }
        // Orbit's wallets: its separate Hyperliquid key and the operator (DIA-3417).
        let orbit = self.orbit_hl_wallets(cfg);
        // Issue 199 (prototype): the Safe re-added Orbit's key after the removal that stopped it.
        self.lift_stop_after_readd(machine, cfg, &orbit, now_ms)
            .await;
        // The Safe approved adding Orbit's key after declining it: the decline no longer stands.
        if self.signer_declined(cfg) {
            self.lift_decline_after_registration(machine, cfg, &orbit, now_ms)
                .await;
        }
        // Safety net: the owner declined Orbit's signer, the permissions no longer carry the
        // step, and Hyperliquid lists one of Orbit's wallets anyway. Orbit stops using it; the
        // status offers the removal.
        // Only a key first listed after the decline: one that was already registered when the
        // owner declined keeps working, and the status offers its removal.
        if self.signer_declined(cfg)
            && !self.live_signer_step(machine)
            && let Ok((agents, _)) = crate::reads::hypercore::extra_agents(cfg.safe).await
        {
            let listed: Vec<Address> = agents
                .iter()
                .map(|a| a.address)
                .filter(|a| orbit.contains(a))
                .collect();
            if !listed.is_empty() && self.declined_key_listed_since(machine, cfg.safe, listed) {
                let _ =
                    crate::hl_agent::LocalStop::for_safe(&state_dir, cfg.safe).engage_declined();
            }
        }
        // A step naming a key Hyperliquid already lists has nothing left to do.
        // Any of the Safe's keys: the step names the one that worked when it was composed, also
        // while a newer one waits for the owner.
        let named = crate::hl_key::keys(&state_dir, cfg.safe)
            .into_iter()
            .find(|key| self.record_listed_step(machine, cfg, *key, None, now_ms));
        if let Some(key) = named
            && let Ok((agents, _)) = crate::reads::hypercore::extra_agents(cfg.safe).await
        {
            self.record_listed_step(machine, cfg, key, Some(&agents), now_ms);
        }
        let Some((facts, record, Some(named))) = self.signer_step(machine, cfg).await else {
            return;
        };
        if facts.status != crate::activation::store::Status::Sent {
            return;
        }
        if let Ok((agents, _)) = crate::reads::hypercore::extra_agents(cfg.safe).await {
            let _ = route::observe_agents(&state_dir, machine, cfg.safe, &agents, now_ms);
        }
        // Listed now, or at any time since: a key the owner replaced before Orbit looked again was
        // added all the same, and its step never needs to run again.
        if route::load_seen(&state_dir, machine)
            .agents
            .contains_key(&named)
        {
            let _ = crate::activation::store::mark_effect_confirmed(&state_dir, &record, now_ms);
        }
    }

    /// The Safe's next transaction number, `None` when unreadable.
    pub(crate) async fn safe_nonce(&self, cfg: &crate::settings::MachineConfig) -> Option<u64> {
        alloy::sol! {
            #[sol(rpc)]
            interface DeclineSafe { function nonce() external view returns (uint256); }
        }
        let providers = self.providers();
        let provider = providers.get(&cfg.chain).ok()?;
        let n = DeclineSafe::new(cfg.safe, provider)
            .nonce()
            .call()
            .await
            .ok()?;
        u64::try_from(n).ok()
    }

    /// Whether Orbit can tell that a replacement of its key came before and Hyperliquid lists the
    /// new key: the Safe executed a replacement batch, and the key it named is listed now. Not
    /// after a decline. Anything unreadable answers no.
    pub(crate) async fn replaced_key_registered(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> bool {
        if self.signer_declined(cfg) {
            return false;
        }
        let state = self.settings().state_dir();
        let Ok((listed, _)) = crate::reads::hypercore::extra_agents(cfg.safe).await else {
            return false;
        };
        for artifact in route::load_all(&state, machine) {
            let Some(replaces) = artifact.replaces.as_ref() else {
                continue;
            };
            if artifact.safe != cfg.safe || !listed.iter().any(|a| a.address == replaces.key) {
                continue;
            }
            if let Ok((state_name, _, _)) = self.signer_observe(cfg, &artifact).await
                && state_name == "executed"
            {
                return true;
            }
        }
        false
    }

    /// Issue 199 (prototype): lifts the stop an executed removal engaged once the Safe has executed
    /// a later batch registering Orbit's key again. That batch is the Safe owners' own approval;
    /// every condition is checked again under the orders check's lock, with its facts read there,
    /// and the lift only happens while the stop still carries this removal's cause.
    async fn lift_stop_after_readd(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        orbit: &[Address],
        now_ms: u64,
    ) {
        let state = self.settings().state_dir();
        let stop = crate::hl_agent::LocalStop::for_safe(&state, cfg.safe);
        for artifact in route::load_all(&state, machine) {
            // Cheap pass first, the same one the Y1 line comes from; the orders facts are read
            // under the lock below.
            let Some((cause, removal)) =
                readd_would_lift(&state, machine, cfg.safe, &artifact, orbit, now_ms)
            else {
                continue;
            };
            let Ok((state_name, _, _)) = self.signer_observe(cfg, &artifact).await else {
                continue;
            };
            if state_name != "executed" {
                continue;
            }
            let _guard = crate::hl_monitor::lock();
            let facts = super::hl_owner_steps::ResumeFacts::read(&state, cfg.safe);
            if !readd_lifts_stop(
                stop.cause().as_deref(),
                &removal,
                &artifact,
                cfg.safe,
                orbit,
                facts.alert.is_some(),
                !facts.unreadable,
                now_ms,
            ) {
                return;
            }
            // As the owner's resume does: the executed removal is done with, then the stop goes.
            if route::discard_removal(&state, machine).is_err() {
                return;
            }
            if let Ok(true) = stop.release_if_cause(&cause) {
                tracing::info!(
                    safe = %cfg.safe,
                    at_ms = now_ms,
                    "the Safe re-added Orbit's Hyperliquid key after removing it; stop lifted"
                );
                // Y4: the owner sees it in Activity.
                if let Err(e) =
                    crate::hl_agent::record_readd_lift(&state, cfg.safe, &cfg.chain, now_ms)
                {
                    tracing::warn!(error = %e, "could not record the lifted stop for Activity");
                }
            }
            return;
        }
    }

    /// Clears the saved "without Orbit's signer" choice once the Safe has executed a registration
    /// of Orbit's own key that was prepared while that choice was saved. Nothing else lifts it.
    async fn lift_decline_after_registration(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        orbit: &[Address],
        now_ms: u64,
    ) {
        let state = self.settings().state_dir();
        for artifact in route::load_all(&state, machine) {
            if !registration_lifts_decline(&artifact, cfg.safe, orbit) {
                continue;
            }
            let Ok((state_name, _, _)) = self.signer_observe(cfg, &artifact).await else {
                continue;
            };
            if state_name == "executed"
                && let Ok(true) = crate::perp_markets::lift_decline(
                    &state,
                    cfg.safe,
                    artifact.safe_tx_hash,
                    artifact.preimage.nonce,
                    artifact.created_at_ms,
                )
            {
                tracing::info!(
                    safe = %cfg.safe,
                    at_ms = now_ms,
                    "the Safe approved Orbit's Hyperliquid key after declining it; decline cleared"
                );
                return;
            }
        }
    }

    /// Whether the live permissions carry a step naming `key` that Orbit hasn't sent (`listed`:
    /// `None`, so the list is only read when it matters). With a list that shows `key` working, that
    /// step is recorded as done.
    fn record_listed_step(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        key: Address,
        listed: Option<&[crate::reads::hypercore::ExtraAgent]>,
        now_ms: u64,
    ) -> bool {
        use crate::{
            activation::{Candidate, store},
            hl_key_life::{KeyLife, key_life},
        };
        let state = self.settings().state_dir();
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let libs = self.libraries();
        let Some(lib) = libs.get(machine) else {
            return false;
        };
        let Some(step) = crate::activation::candidates(&installed, 999, lib)
            .into_iter()
            .find(|c| {
                matches!(c, Candidate::Live { declared, action, digest, .. }
                    if declared.instruction_key == crate::perp_markets::SIGNER_KEY
                        && crate::perp_markets::is_template_package(&declared.package_id)
                        && crate::activation::leaf_names(action, key)
                        && store::load(&state, cfg.safe, 999, *digest)
                            .is_ok_and(|r| r.is_none_or(|r| r.status != store::Status::Sent)))
            })
        else {
            return false;
        };
        if let Some(listed) = listed
            && matches!(
                key_life(key, listed, false, None, now_ms),
                KeyLife::Working { .. } | KeyLife::ExpiringSoon { .. }
            )
        {
            let _ = crate::activation::already_in_effect(&state, cfg.safe, 999, &step, now_ms);
        }
        true
    }

    /// The instruction keys whose steps must not run: Orbit's signer step while the owner's
    /// Hyperliquid stop is engaged, while the perps draft declines the signer, or while a removal
    /// is prepared.
    pub(crate) fn signer_stopped_keys(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
    ) -> std::collections::BTreeSet<String> {
        if self.signer_step_refused(machine, cfg.safe) {
            [crate::perp_markets::SIGNER_KEY.to_string()].into()
        } else {
            Default::default()
        }
    }

    /// The names Hyperliquid lists for Orbit's wallets on this Safe (DIA-3417: the operator from
    /// before 0.1.16 first, then the separate key), and the wallet of Orbit's that acts by that
    /// list. Fails closed: an unreadable list prepares nothing.
    async fn operator_listed_names(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        wallets: &[Address],
    ) -> Result<(Vec<String>, Option<Address>), McpError> {
        let (agents, _) = crate::reads::hypercore::extra_agents(cfg.safe)
            .await
            .map_err(|_| {
                err("Hyperliquid is busy right now, so Orbit can't see which names to remove. Nothing was prepared; try again in a minute.")
            })?;
        let listed: Vec<route::Signer> = agents
            .iter()
            .filter(|a| !a.address.is_zero())
            .map(|a| route::Signer {
                address: a.address,
                name: a.name.clone(),
            })
            .collect();
        // A removal goes by the list just read, whether or not it could be recorded.
        if let Err(why) = route::observe_agents(
            &self.settings().state_dir(),
            machine,
            cfg.safe,
            &agents,
            crate::reads::hypercore::now(),
        ) {
            tracing::warn!(%why, "Hyperliquid's list of signers could not be recorded");
        }
        Ok((
            wallets
                .iter()
                .flat_map(|w| route::listed_names(&listed, *w))
                .collect(),
            self.hl_identity(cfg, Some(&agents)).map(|i| i.address),
        ))
    }

    /// The owner's saved perps choice is "without Orbit's signer".
    pub(crate) fn signer_declined(&self, cfg: &crate::settings::MachineConfig) -> bool {
        crate::perp_markets::load(&self.settings().state_dir(), cfg.safe)
            .ok()
            .flatten()
            .is_some_and(|d| crate::perp_markets::declined(&d))
    }

    /// The signer step stays out of new permissions and is not sent: the owner stopped, declined or
    /// is removing Orbit's signer. Skipping the market list afterwards needs no signature, so it
    /// doesn't take back a decline the Safe approved. It does cancel one the Safe never approved:
    /// then the permissions still carry the step.
    pub(crate) fn signer_step_refused(&self, machine: &str, safe: Address) -> bool {
        let state = self.settings().state_dir();
        signer_step_held(
            crate::hl_agent::LocalStop::for_safe(&state, safe).engaged(),
            crate::perp_markets::load(&state, safe)
                .ok()
                .flatten()
                .is_some_and(|d| {
                    crate::perp_markets::declined(&d)
                        || (d.without_signer && !self.live_signer_step(machine))
                }),
            route::load_removal(&state, machine).is_some_and(|r| r.safe == safe),
        )
    }

    /// Whether new permissions leave the signer step out: the owner refused it, or one of the
    /// Safe's own keys already works. While Hyperliquid can't be read, a key it listed before counts
    /// as working, so an unrelated update still goes through.
    pub(crate) async fn signer_step_not_needed(&self, machine: &str, safe: Address) -> bool {
        if self.signer_step_refused(machine, safe) {
            return true;
        }
        let listed = crate::reads::hypercore::extra_agents(safe)
            .await
            .ok()
            .map(|(agents, _)| agents);
        self.own_key_in_place(machine, safe, listed.as_deref())
    }

    pub(crate) fn own_key_in_place(
        &self,
        machine: &str,
        safe: Address,
        listed: Option<&[crate::reads::hypercore::ExtraAgent]>,
    ) -> bool {
        let state = self.settings().state_dir();
        let Some(listed) = listed else {
            // Any of them: the current one can be a replacement that still waits for the owner.
            return self.key_once_listed(machine, safe, &crate::hl_key::keys(&state, safe));
        };
        // A key whose expiry can't be read is registered: a step would name it again.
        let now_ms = crate::reads::hypercore::now();
        self.working_own_key(machine, safe, listed).is_some()
            || crate::hl_key::current(&state, safe).is_some_and(|key| {
                crate::hl_key_life::key_life(key, listed, true, None, now_ms)
                    == crate::hl_key_life::KeyLife::ExpiryUnreadable
            })
    }

    /// Hyperliquid listed one of these keys of the Safe before, and the owner hasn't removed it.
    /// Whether it still works, only Hyperliquid's list says.
    fn key_once_listed(&self, machine: &str, safe: Address, keys: &[Address]) -> bool {
        let state = self.settings().state_dir();
        let seen = route::load_seen(&state, machine);
        let used = crate::hl_key::once_listed(&state, safe);
        keys.iter().any(|key| {
            !seen.removed.contains_key(key) && (seen.agents.contains_key(key) || used.contains(key))
        })
    }

    /// The Safe's own key that Hyperliquid lists and takes orders from. Never one the owner removed,
    /// even while Hyperliquid still lists it.
    fn working_own_key(
        &self,
        machine: &str,
        safe: Address,
        listed: &[crate::reads::hypercore::ExtraAgent],
    ) -> Option<Address> {
        let state = self.settings().state_dir();
        let now_ms = crate::reads::hypercore::now();
        let removed = route::load_seen(&state, machine).removed;
        crate::hl_key::keys(&state, safe).into_iter().find(|key| {
            !removed.contains_key(key)
                && matches!(
                    crate::hl_key_life::key_life(*key, listed, true, None, now_ms),
                    crate::hl_key_life::KeyLife::Working { .. }
                        | crate::hl_key_life::KeyLife::ExpiringSoon { .. }
                )
        })
    }

    /// Do the live permissions carry Orbit's signer step?
    pub(crate) fn live_signer_step(&self, machine: &str) -> bool {
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        let libs = self.libraries();
        libs.get(machine).is_some_and(|lib| {
            crate::activation::candidates(&installed, 999, lib)
                .into_iter()
                .any(|c| {
                    matches!(c, crate::activation::Candidate::Live { declared, .. }
                        if declared.instruction_key == crate::perp_markets::SIGNER_KEY)
                })
        })
    }

    /// Whether Orbit's use of its signer is stopped for this Safe: the owner's stop, an executed
    /// removal, or a declined signer Hyperliquid still lists although the permissions dropped it.
    /// Reads only.
    pub(crate) async fn signer_use_stopped(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        listed_operator: Option<Address>,
    ) -> bool {
        crate::hl_agent::LocalStop::for_safe(&self.settings().state_dir(), cfg.safe).engaged()
            || self
                .signer_removal_state(machine, cfg)
                .await
                .is_some_and(|(s, _)| s == "executed")
            || (declined_still_listed(
                self.signer_declined(cfg),
                listed_operator.is_some(),
                self.live_signer_step(machine),
            ) && self.declined_key_listed_since(
                machine,
                cfg.safe,
                listed_operator.into_iter().collect(),
            ))
    }

    /// [`listed_since_decline`] on this Safe's records: what Orbit first saw when, and when the
    /// owner's decline was saved.
    pub(crate) fn declined_key_listed_since(
        &self,
        machine: &str,
        safe: Address,
        listed: Vec<Address>,
    ) -> bool {
        let state = self.settings().state_dir();
        let declined_at_ms = crate::perp_markets::load(&state, safe)
            .ok()
            .flatten()
            .and_then(|d| d.first_declined_at_ms.or(d.declined_at_ms));
        listed_since_decline(&route::load_seen(&state, machine), &listed, declined_at_ms)
    }

    /// A perps edit that declines Orbit's signer while the live root carries the step is a
    /// removal: the update batch then also removes Orbit's signer at Hyperliquid under every name
    /// Hyperliquid lists for the operator, in the same signature. `None` when this composition
    /// removes no signer step.
    pub(crate) async fn declined_signer_removal(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        removes_step: bool,
        draft: Option<&crate::perp_markets::Draft>,
    ) -> Result<Option<(Vec<crate::owner_tx::OwnerCall>, Address, Vec<String>)>, McpError> {
        if !removes_step || crate::perp_markets::declined_step_packages(draft).is_empty() {
            return Ok(None);
        }
        let mut orbit = self.orbit_hl_wallets(cfg);
        if orbit.is_empty() {
            return Ok(None);
        }
        orbit.reverse();
        let (listed, acting) = self.operator_listed_names(machine, cfg, &orbit).await?;
        let Some(operator) = acting else {
            return Ok(None);
        };
        // `Some(sent_at)` for a sent step (its time, when recorded).
        let step_sent = self
            .signer_step(machine, cfg)
            .await
            .filter(|(f, _, _)| f.status == crate::activation::store::Status::Sent)
            .map(|(f, _, _)| f.sent_at_ms);
        let now_ms = crate::reads::hypercore::now();
        let Some(names) = decline_plan(listed, step_sent, now_ms).map_err(|sentence| {
            McpError::invalid_params(sentence, Some(json!({"code": "signer_still_being_added"})))
        })?
        else {
            return Ok(None);
        };
        let calls = route::removal_owner_calls(&names).map_err(err)?;
        Ok(Some((calls, operator, names)))
    }

    /// Record a removal that rides a permissions update producing `root`.
    pub(crate) fn record_signer_removal(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        operator: Address,
        names: Vec<String>,
        root: alloy::primitives::B256,
    ) -> Result<(), McpError> {
        route::save_removal(
            &self.settings().state_dir(),
            &route::Removal {
                machine: machine.to_string(),
                safe: cfg.safe,
                operator,
                names,
                root: Some(root),
                batch: None,
                created_at_ms: crate::reads::hypercore::now(),
                agent: Some(route::REMOVED_AGENT),
            },
        )
        .map_err(err)
    }
}

#[tool_router(router = hyperliquid_signer_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Who can sign Hyperliquid account actions (leverage, margin) for a HyperEVM Safe: the Safe's owner wallets, the API wallets Hyperliquid lists for the Safe (extraAgents, the only source of 'registered'), the latest prepared owner batch and whether it was executed. `state` is checking|not_registered|registering|approved_waiting|registered|expired|stopped|read_failed and `summary` is the sentence to relay. Pass safe, expected_safe and expected_chain_id."
    )]
    pub(crate) async fn get_hyperliquid_signer_status(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        // A read that can't answer is a tool result the agent sees (`isError`), never a
        // protocol error.
        let cfg = match self.signer_identity(&args.safe, args.expected_safe, args.expected_chain_id)
        {
            Ok(cfg) => cfg,
            Err(e) => return Ok(refusal_result(e)),
        };
        match self.signer_status_for(&args.safe, &cfg).await {
            Ok(body) => status_output(registered_view(body)),
            Err(e) => Ok(refusal_result(e)),
        }
    }

    #[tool(
        description = "LOCAL FILES + fork simulation. Prepare the owner batch that registers owner wallets, or Orbit's own wallet, as the Safe's Hyperliquid signers. Naming Orbit's wallet (its operator address, as before) registers Orbit's separate Hyperliquid key, created here on first use; the operator itself is never registered. A registered wallet can place and close trades, and move funds into a trading pool someone else runs (a Hyperliquid vault), on the Safe's Hyperliquid account outside the mandate, but can't withdraw to another wallet (CoreWriter action 9, one call per wallet); the user reviews and executes it in the Safe app, Orbit never executes it. Show `consent_line` and get the owner's explicit approval before proposing. Refuses wallets that do not own the Safe, wallets Hyperliquid already lists, wallets it removed before, a clashing name, a Safe with no Hyperliquid trading account yet (move USDC to it first), and any request while an earlier batch awaits execution; also refuses Orbit's wallet while a removal of Orbit's signer still awaits the owner (code signer_removal_pending): only on the owner's word, discard_prepared_removal: true discards that removal once the new batch is prepared, or when nothing new needs preparing (nothing on chain changes; removal_discarded is the sentence to relay). A removal that can't run any more is set aside the same way, and one whose state can't be checked refuses (code signer_removal_unreadable, retry). When the account can't be confirmed it warns in core_account_warning. Pass safe, expected_safe, expected_chain_id, wallets[] and an optional name."
    )]
    pub(crate) async fn prepare_hyperliquid_signer(
        &self,
        Parameters(args): Parameters<PrepareHyperliquidSignerArgs>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.signer_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return Err(err(format!(
                "Hyperliquid signers apply to HyperEVM Safes; this Safe is on {}.",
                crate::kit_chain::display_name(&cfg.chain)
            )));
        }
        // An executed removal is recorded before anything is offered.
        self.settle_signer_route(&args.safe, &cfg).await;
        // DIA-3417: Orbit's own wallet (its operator, as agents name it, or its separate key)
        // always means the separate Hyperliquid key, created here the first time. The operator is
        // never put in a registration.
        let orbit = self.orbit_hl_wallets(&cfg);
        let names_orbit = names_orbit(&args.wallets, &orbit);
        if args.replace && !(names_orbit && args.wallets.iter().all(|w| orbit.contains(w))) {
            return Err(err(
                "Replacing Orbit's Hyperliquid key takes only Orbit's own wallet. Nothing was prepared.",
            ));
        }
        // A removal of Orbit's signer that still waits for the owner and adding Orbit's signer
        // would be two contradictory owner batches: refused, unless the owner asked to discard the
        // removal. A removal that can never run (superseded) or would do nothing (stale) is set
        // aside with its own plain words. A removal whose state can't be read refuses (fail
        // closed, retryable). An executed removal is never discarded. Discarding happens only
        // once the new batch is saved.
        let mut discard: Option<&'static str> = None;
        let mut executed_removal: Option<route::Removal> = None;
        let state_dir = self.settings().state_dir();
        if route::load_removal(&state_dir, &args.safe).is_some_and(|r| r.safe == cfg.safe) {
            match self.signer_removal_state(&args.safe, &cfg).await {
                None => {
                    return Err(McpError::invalid_params(
                        route::REMOVAL_UNREADABLE,
                        Some(json!({"code": "signer_removal_unreadable", "retry": true})),
                    ));
                }
                Some(("executed", removal)) => executed_removal = Some(removal),
                Some(("superseded" | "stale", _)) => discard = Some(route::REMOVAL_SET_ASIDE),
                Some((removal_state, _)) => {
                    if args.discard_prepared_removal {
                        discard = Some(route::REMOVAL_DISCARDED);
                    } else if names_orbit {
                        return Err(McpError::invalid_params(
                            route::REMOVAL_PENDING,
                            Some(json!({
                                "code": "signer_removal_pending",
                                "removal_state": removal_state,
                                "next": "On the owner's word only: call prepare_hyperliquid_signer again with discard_prepared_removal: true.",
                            })),
                        ));
                    }
                }
            }
        }
        let base = args
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(route::DEFAULT_NAME);
        if args.wallets.is_empty() {
            return Err(err("Choose at least one owner wallet."));
        }
        // Orbit's operator is always registered under its reserved name, which no owner wallet may take.
        if route::is_reserved(base) {
            return Err(err(format!(
                "`{}` is kept for Orbit's own signer. Choose another name for your wallet.",
                route::OPERATOR_NAME
            )));
        }
        let owner_wallets = args.wallets.iter().filter(|w| !orbit.contains(w)).count();
        // Validate the names that will be sent, not the base plus a guess at the suffix.
        let proposed = route::signer_names(base, owner_wallets);
        if let Some(bad) = proposed.iter().find(|n| !route::valid_name(n)) {
            return Err(err(format!(
                "`{bad}` cannot be registered: a Hyperliquid signer name is letters, digits and dashes, 1 to {} characters, and each wallet after the first adds `-2`, `-3` to it. Choose a shorter name.",
                route::MAX_NAME_LEN
            )));
        }
        let settings = self.settings();
        let state = settings.state_dir();
        if let Some(latest) = route::load_all(&state, &args.safe).into_iter().next() {
            // Only whether the batch can still run matters here; a batch the Safe moved past
            // never blocks a new one.
            if self.signer_batch_waiting(&cfg, &latest).await? {
                // Nothing new is prepared, but a discard asked for (or a removal set aside) still
                // happens and is said.
                if discard.is_some() {
                    route::discard_removal(&state, &args.safe).map_err(err)?;
                }
                let mut body = self.signer_status_for(&args.safe, &cfg).await?;
                body["removal_discarded"] = json!(discard);
                body["prepared"] = json!(false);
                body["message"] = json!(
                    "A signer registration is already waiting for your approval. Execute or discard it in the Safe app before preparing another."
                );
                return output(body);
            }
        }
        // A registration mined before the Core account exists is ignored by Hyperliquid and
        // waits forever. Refuse with the one step that works; when existence can't be read,
        // warn and continue.
        let core_account_warning =
            core_account_gate(self.core_account_exists(&cfg, None).await).map_err(err)?;
        let (owners, _) = self.signer_owners(&cfg).await?;
        // Orbit's own wallet is registerable too, and it is the path the product offers first. It
        // is not an owner, so owner-ness alone cannot be the rule: the owners approving this batch
        // are choosing who may act. Since 0.1.16 that wallet is Orbit's separate Hyperliquid key,
        // never the operator the module trusts (DIA-3417); a package step naming the operator is
        // never taken instead.
        if let Some(stranger) = args
            .wallets
            .iter()
            .find(|w| !owners.contains(w) && !orbit.contains(w))
        {
            return Err(err(format!(
                "That wallet is neither one of your approval keys nor Orbit's own wallet, so registering it would hand Hyperliquid authority to something you have not chosen. Pick one of your approval keys, or Orbit's wallet. ({})",
                short(*stranger)
            )));
        }
        let (listed, _) = crate::reads::hypercore::extra_agents(cfg.safe)
            .await
            .map_err(|_| {
                err("Hyperliquid is busy right now; the signer status will update when it answers.")
            })?;
        let now_ms = crate::reads::hypercore::now();
        route::observe_agents(&state, &args.safe, cfg.safe, &listed, now_ms).map_err(err)?;
        let seen = route::load_seen(&state, &args.safe);
        let on = |w: &Address| listed.iter().any(|a| a.address == *w);
        // Orbit's key is replaced when the owner asks, and when the one it had can't act any more:
        // registering that one again would do nothing. Only a key Hyperliquid has listed can be
        // replaced: before that, asking to replace registers it as usual and claims nothing new.
        let replace = names_orbit
            && ((args.replace && crate::hl_key_life::told_about(&orbit, &listed, &seen).is_some())
                || crate::hl_key_life::told_about(&orbit, &listed, &seen).is_some_and(|a| {
                    matches!(
                        crate::hl_key_life::key_life(
                            a,
                            &listed,
                            true,
                            seen.agents.get(&a).and_then(|s| s.valid_until_ms),
                            now_ms,
                        ),
                        crate::hl_key_life::KeyLife::Expired
                            | crate::hl_key_life::KeyLife::NoLongerListed
                    )
                }));
        // A step the owner already approved was just sent and Hyperliquid doesn't list its key yet:
        // a batch now would name that same key and call it new.
        if names_orbit
            && let Some((facts, _, Some(named))) = self.signer_step(&args.safe, &cfg).await
            && facts.status == crate::activation::store::Status::Sent
            && !facts.ignored_for_no_account
            && !on(&named)
        {
            decline_plan(Vec::new(), Some(facts.sent_at_ms), now_ms).map_err(|sentence| {
                McpError::invalid_params(
                    sentence,
                    Some(json!({"code": "signer_still_being_added", "retry": true})),
                )
            })?;
        }
        // The key is made only once the request is known to be one Orbit will prepare.
        let (wallets, operator) = if names_orbit {
            let main = cfg.read_operator(self.signer_operator());
            let working = orbit
                .iter()
                .copied()
                .find(|w| !replace && Some(*w) != main && on(w) && !seen.removed.contains_key(w));
            // Hyperliquid never takes a key again that it listed or the owner removed.
            let spent = crate::hl_key_life::spent_for_batch(
                &crate::hl_key::once_listed(&state, cfg.safe),
                &seen,
            );
            let key = match working {
                Some(key) => Ok(key),
                None => self.fresh_hl_key(cfg.safe, &spent),
            }
            .map_err(|why| err(key_not_made(&why)))?;
            (registered_wallets(&args.wallets, &orbit, key), Some(key))
        } else {
            (args.wallets.clone(), None)
        };
        let listed_signers: Vec<route::Signer> = listed
            .iter()
            .map(|a| route::Signer {
                address: a.address,
                name: a.name.clone(),
            })
            .collect();
        let removed = route::deregistered(&seen, &listed_signers);
        if let Some(gone) = wallets.iter().find(|w| removed.contains(w)) {
            return Err(err(format!(
                "This wallet was a signer before and was removed; Hyperliquid can't reuse it. Pick a different wallet of yours. ({})",
                short(*gone)
            )));
        }
        let fresh: Vec<Address> = wallets
            .iter()
            .copied()
            .filter(|w| !listed.iter().any(|a| a.address == *w))
            .collect();
        if fresh.is_empty() {
            // As above, the discard is honoured and said.
            if discard.is_some() {
                route::discard_removal(&state, &args.safe).map_err(err)?;
            }
            let mut body = self.signer_status_for(&args.safe, &cfg).await?;
            body["removal_discarded"] = json!(discard);
            body["prepared"] = json!(false);
            body["message"] = json!(
                "Already registered. Hyperliquid already lists every wallet you chose; nothing needs to be sent."
            );
            return output(body);
        }
        let mut names =
            route::signer_names(base, fresh.iter().filter(|w| Some(**w) != operator).count())
                .into_iter();
        if let Some(clash) = names
            .clone()
            .find(|n| listed.iter().any(|a| a.name.eq_ignore_ascii_case(n)))
        {
            return Err(err(format!(
                "A signer with this name already exists. Choose another name. ({clash})"
            )));
        }
        // The operator takes its fixed name; one already listed under it (an earlier operator)
        // is replaced by design.
        let mut signers: Vec<route::Signer> = Vec::with_capacity(fresh.len());
        for address in &fresh {
            let name = if Some(*address) == operator {
                route::OPERATOR_NAME.to_string()
            } else {
                names
                    .next()
                    .ok_or_else(|| err("A signer name is missing."))?
            };
            signers.push(route::Signer {
                address: *address,
                name,
            });
        }
        let mut calls = route::route_calls(&signers).map_err(err)?;
        route::verify_route(&calls).map_err(err)?;
        // DIA-3417 (owner Q6): registering the separate key where Hyperliquid still lists Orbit's
        // main key is the switch. The key takes the reserved name (replacing that entry); every
        // other name the main key has is removed in the same batch.
        let switch = if operator.is_some() && signers.iter().any(|s| Some(s.address) == operator) {
            // A replacement also removes Orbit's older keys; the plain switch only the main key.
            let old: Vec<Address> = if replace {
                orbit
                    .iter()
                    .copied()
                    .filter(|w| Some(*w) != operator)
                    .collect()
            } else {
                cfg.read_operator(self.signer_operator())
                    .into_iter()
                    .collect()
            };
            crate::hl_key::switch_plan(&listed, &old)
        } else {
            crate::hl_key::SwitchPlan::default()
        };
        if !switch.removals.is_empty() {
            calls.extend(route::removal_calls(&switch.removals).map_err(err)?);
        }
        // A "without Orbit's signer" choice saved before choices carried a transaction number is
        // stamped now, before the batch, so the owner executing this registration clears it.
        if operator.is_some()
            && let Some(nonce) = self.safe_nonce(&cfg).await
        {
            let _guard = crate::settings_consent::DRAFT_LOCK
                .lock()
                .map_err(|e| err(e.to_string()))?;
            crate::perp_markets::stamp_unstamped_decline(&state, cfg.safe, nonce, now_ms)
                .map_err(err)?;
        }
        let mut artifact = self
            .signer_route_artifact(
                &args.safe,
                &cfg,
                args.expected_chain_id,
                &calls,
                signers.clone(),
                "makina-hyperliquid-signer",
                "Register Hyperliquid signer wallets for the Safe",
            )
            .await?;
        // Issue 199 Y1: a re-add whose execution lifts the removal's stop says so in its batch
        // description too, from the same check as the lift itself.
        // Judged as the batch will be once it says so: the same check the lift makes.
        let said = route::Artifact {
            resumes_line: true,
            ..artifact.clone()
        };
        if readd_would_lift(
            &state,
            &args.safe,
            cfg.safe,
            &said,
            &self.orbit_hl_wallets(&cfg),
            artifact.created_at_ms,
        )
        .is_some()
        {
            artifact.tx_builder_json = described_again(
                &artifact,
                &calls,
                "makina-hyperliquid-signer",
                &format!("Register Hyperliquid signer wallets for the Safe. {READD_RESUMES_LINE}"),
            )
            .map_err(err)?;
            artifact.resumes_line = true;
        }
        // Whether a name left behind is the main key's (its own sentence) or only the older
        // separate key's.
        let main = cfg.read_operator(self.signer_operator());
        let left_main = listed.iter().any(|a| {
            Some(a.address) == main && switch.left.iter().any(|n| n.eq_ignore_ascii_case(&a.name))
        });
        artifact.replaces = operator.filter(|_| replace).map(|key| route::Replaces {
            key,
            old_listed: switch.old_listed,
            left: switch.left.clone(),
            left_main,
        });
        route::save(&state, &artifact).map_err(err)?;
        if discard.is_some() {
            route::discard_removal(&state, &args.safe).map_err(err)?;
        }
        // The owner is adding Orbit's signer again after an earlier removal ran. That removal is
        // over: its stop and its wallets stay recorded, and its file goes, or the status would go
        // on judging the new key by it. Kept when the record couldn't be written.
        if names_orbit
            && let Some(removal) = &executed_removal
            && (removal_seen_executed(&state, &args.safe, removal)
                || self.record_executed_removal(&cfg, removal, now_ms).is_ok())
        {
            route::discard_removal(&state, &args.safe).map_err(err)?;
        }
        let mut body = self.signer_status_for(&args.safe, &cfg).await?;
        body["core_account_warning"] = json!(core_account_warning);
        body["prepared"] = json!(true);
        body["consent_line"] = json!(
            signers
                .iter()
                .map(|s| route::consent_line(s.address, Some(s.address) == operator))
                .collect::<Vec<_>>()
        );
        // The plain sentence for Orbit's own signer.
        if signers.iter().any(|s| Some(s.address) == operator) {
            body["owner_sentence"] = json!(route::OPTION_B_SENTENCE);
            // The switch (owner Q6): never claim more than the batch does.
            if let Some(replaces) = &artifact.replaces {
                body["owner_sentence"] = json!(crate::hl_key_life::prepared(replaces));
            } else if switch.complete() {
                body["switch_prepared"] = json!(crate::hl_key::SWITCH_PREPARED);
                body["owner_sentence"] = json!(crate::hl_key::SWITCH_PREPARED);
            } else if switch.old_listed {
                let partial = crate::hl_key::switch_partial(&switch.left);
                body["switch_partial"] = json!(partial);
                body["owner_sentence"] = json!(partial);
            }
        }
        body["message"] = json!(
            "Prepared. Show the consent line, then hand the batch to the user: they review and execute it in the Safe app; the state moves only when Hyperliquid lists the wallet."
        );
        body["removal_discarded"] = json!(discard);
        output(body)
    }

    #[tool(
        description = "LOCAL FILES + fork simulation. Prepare ONE owner batch that removes Orbit's own signer from a HyperEVM Safe's Hyperliquid account (one CoreWriter action 9 per name Hyperliquid lists for Orbit's wallet, approving the zero address under that same name, which removes Orbit's signer at Hyperliquid; a name that isn't listed is never touched) and, in the same batch, drops the signer step from the Safe's permissions so nothing can add it back. The owner reviews and executes it in the Safe app; Orbit never executes it. When the step is in the permissions the batch is a permissions update: relay settings_review and finish it with finalize_root_update. Show owner_sentence (what the batch will do). Afterwards Orbit stops using its signer for this Safe; get_hyperliquid_signer_status says removed only once Hyperliquid no longer lists Orbit's wallet. Refuses when Hyperliquid can't be read, or lists no signer of Orbit's and the permissions carry no step. Pass safe, expected_safe and expected_chain_id."
    )]
    pub(crate) async fn prepare_hyperliquid_signer_removal(
        &self,
        Parameters(args): Parameters<crate::watchdog_settings::Identity>,
    ) -> Result<CallToolResult, McpError> {
        let cfg = self.signer_identity(&args.safe, args.expected_safe, args.expected_chain_id)?;
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return Err(err(format!(
                "Hyperliquid signers apply to HyperEVM Safes; this Safe is on {}.",
                crate::kit_chain::display_name(&cfg.chain)
            )));
        }
        // DIA-3417: Orbit's wallets are its separate Hyperliquid key and, from before 0.1.16, the
        // operator. Both are removed, the operator's names first.
        let mut orbit = self.orbit_hl_wallets(&cfg);
        let nothing_here = || {
            err(
                "Orbit has no Hyperliquid key or operator wallet set up here, so there is no signer of Orbit's to remove.",
            )
        };
        if orbit.is_empty() {
            return Err(nothing_here());
        }
        orbit.reverse();
        self.settle_signer_route(&args.safe, &cfg).await;
        let state = self.settings().state_dir();
        let now_ms = crate::reads::hypercore::now();
        // Every name Hyperliquid lists for Orbit's wallets, and no other: a name that isn't listed
        // has nothing to remove.
        let (names, acting) = self.operator_listed_names(&args.safe, &cfg, &orbit).await?;
        let operator = acting.ok_or_else(nothing_here)?;
        // The signer step positions the live root carries (dropped in the same signature).
        let step_ids: Vec<String> = {
            let installed = self.inner.packages.list(&args.safe).unwrap_or_default();
            let libs = self.libraries();
            libs.get(&args.safe)
                .map(|lib| {
                    crate::activation::candidates(&installed, 999, lib)
                        .into_iter()
                        .filter_map(|c| match c {
                            crate::activation::Candidate::Live {
                                declared,
                                position_id,
                                ..
                            } if declared.instruction_key == crate::perp_markets::SIGNER_KEY => {
                                Some(position_id)
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        if names.is_empty() && step_ids.is_empty() {
            return Err(err(
                "Hyperliquid doesn't list Orbit's signer for this Safe, and your permissions can't add it, so there is nothing to remove.",
            ));
        }
        let owner_sentence = if names.is_empty() {
            route::REMOVAL_PREPARED_STEP_ONLY
        } else {
            route::REMOVAL_PREPARED
        };
        if step_ids.is_empty() {
            // Option (b) Safes: the step was never in the root.
            let calls = route::removal_calls(&names).map_err(err)?;
            route::verify_removal(&calls, &names).map_err(err)?;
            let artifact = self
                .signer_route_artifact(
                    &args.safe,
                    &cfg,
                    args.expected_chain_id,
                    &calls,
                    names
                        .iter()
                        .map(|n| route::Signer {
                            address: route::REMOVED_AGENT,
                            name: n.clone(),
                        })
                        .collect(),
                    "makina-hyperliquid-signer-removal",
                    "Remove Orbit's signer from the Safe's Hyperliquid account",
                )
                .await?;
            route::save_removal(
                &state,
                &route::Removal {
                    machine: args.safe.clone(),
                    safe: cfg.safe,
                    operator,
                    names: names.clone(),
                    root: None,
                    batch: Some(artifact.clone()),
                    created_at_ms: now_ms,
                    agent: Some(route::REMOVED_AGENT),
                },
            )
            .map_err(err)?;
            return output(json!({
                "route": route::ROUTE,
                "safe": args.safe,
                "safe_address": cfg.safe,
                "prepared": true,
                "kind": "owner_batch",
                "replaces_names": names,
                "batch": {
                    "safe_tx_hash": artifact.safe_tx_hash,
                    "nonce": artifact.preimage.nonce,
                    "calls": crate::onboard::batch_show::render(&artifact.preimage),
                    "tx_builder_json": artifact.tx_builder_json,
                    "simulation": artifact.simulation,
                },
                "removal": {"state": "awaiting_owner_execution", "names": names},
                "owner_sentence": owner_sentence,
                "message": "Prepared. Show owner_sentence, then hand the batch to the user: they review and execute it in the Safe app. get_hyperliquid_signer_status says removed only once Hyperliquid no longer lists Orbit's wallet.",
            }));
        }
        let first_calls = if names.is_empty() {
            Vec::new()
        } else {
            route::removal_owner_calls(&names).map_err(err)?
        };
        let compose = super::ComposeRootArgs {
            gas_top_up_revision: None,
            erc20_allowlist_revision: None,
            perp_market_revision: None,
            machine: Some(args.safe.clone()),
            add_packages: Some(Vec::new()),
            remove_position_ids: Some(step_ids.clone()),
            exclusion_reasons: Some(
                step_ids
                    .iter()
                    .map(|id| {
                        (
                            id.clone(),
                            "Removing Orbit's signer from your Hyperliquid account".to_string(),
                        )
                    })
                    .collect(),
            ),
            keep_existing: Some(true),
            accept_changed_existing: None,
            include_requirements: Some(false),
            accept_inoperable: None,
            probe: None,
            probe_positions: None,
            accept_suspect_routes: None,
            bridge_loss_cap_bps: None,
            module_cooldown_seconds: None,
        };
        // Removal only; it never waits on the module-wait question.
        let composed = self
            .compose_root_inner(compose, None, first_calls, true)
            .await?;
        let mut body: Value = composed
            .content
            .iter()
            .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
            .ok_or_else(|| err("The removal couldn't be prepared. Nothing was sent."))?;
        // Fail closed: the batch must carry exactly the reviewed removal calls
        // first, in order, and a new root.
        if !batch_starts_with_removal(&body["tx_builder_json"], &names) {
            return Err(err(
                "The removal couldn't be prepared as one approval. Nothing was sent.",
            ));
        }
        let Some(root) = body["root_diff"]["new_root"]
            .as_str()
            .and_then(|r| r.parse::<alloy::primitives::B256>().ok())
        else {
            return Err(err(
                "The removal couldn't be prepared as one approval. Nothing was sent.",
            ));
        };
        self.record_signer_removal(&args.safe, &cfg, operator, names.clone(), root)?;
        // The page's waiting-update card says what this update does (#367): this sentence, kept
        // beside the reviewed batch it was composed for.
        if let Some(digest) = body["reviewed_batch"]["safe_tx_hash"]
            .as_str()
            .and_then(|d| d.parse::<alloy::primitives::B256>().ok())
            && let Err(why) = super::finalize_setup::save_owner_sentence(
                &state,
                &args.safe,
                digest,
                owner_sentence,
            )
        {
            tracing::warn!(%why, "the removal's sentence could not be kept with its review");
        }
        body["kind"] = json!("permissions_update");
        body["replaces_names"] = json!(names);
        body["owner_sentence"] = json!(owner_sentence);
        body["removal"] = json!({"state": "awaiting_owner_execution", "names": names, "dropped_position_ids": step_ids});
        output(body)
    }
}

/// Does this Tx-Builder batch start with exactly the removal calls for
/// `names`, in order (value 0, the reviewed target and bytes)?
pub(crate) fn batch_starts_with_removal(batch: &Value, names: &[String]) -> bool {
    if names.is_empty() {
        return true;
    }
    let Ok(expected) = route::removal_calls(names) else {
        return false;
    };
    let Some(txs) = batch["transactions"].as_array() else {
        return false;
    };
    txs.len() > expected.len()
        && expected.iter().zip(txs).all(|(e, t)| {
            t["to"].as_str().and_then(|a| a.parse::<Address>().ok()) == Some(e.to)
                && t["value"].as_str() == Some("0")
                && t["data"].as_str().map(str::to_ascii_lowercase)
                    == Some(format!("0x{}", alloy::hex::encode(&e.data)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn signer(byte: u8, name: &str) -> route::Signer {
        route::Signer {
            address: Address::repeat_byte(byte),
            name: name.into(),
        }
    }
    fn artifact(signers: Vec<route::Signer>) -> route::Artifact {
        route::Artifact {
            machine: "hyper".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: Address::repeat_byte(9),
            signers,
            preimage: crate::onboard::batch_show::BatchPreimage {
                safe: Address::repeat_byte(9),
                chain_id: 999,
                nonce: 4,
                calls: vec![],
                value_route: true,
            },
            safe_tx_hash: Default::default(),
            tx_builder_json: "{}".into(),
            from_block: 1,
            created_at_ms: 1,
            simulation: "test".into(),
            replaces: None,
            after_decline: false,
            resumes_line: false,
        }
    }

    #[test]
    fn state_comes_only_from_hyperliquid_and_the_chain_never_from_a_proposal() {
        let owners = [Address::repeat_byte(1), Address::repeat_byte(2)];
        let (state, _, summary) = decide(Some(&[]), &owners, None, 0, false);
        assert_eq!(state, "not_registered");
        assert!(summary.starts_with("No signer yet."));
        let a = artifact(vec![signer(1, "dialectic-safe")]);
        let (state, signers, summary) = decide(
            Some(&[]),
            &owners,
            Some((&a, "awaiting_owner_execution", None)),
            0,
            false,
        );
        assert_eq!(state, "registering");
        assert_eq!(signers[0]["state"], "registering");
        assert!(
            summary.starts_with("Registering dialectic-safe. Import the batch in your Safe app")
        );
        let (state, signers, summary) = decide(
            Some(&[]),
            &owners,
            Some((&a, "executed", Some(1_000))),
            2_000,
            false,
        );
        assert_eq!(state, "approved_waiting");
        assert_eq!(signers[0]["state"], "approved_waiting");
        assert_eq!(
            summary,
            "Approved. Waiting for Hyperliquid to list the signer."
        );
        assert!(!summary.contains("Registered"));
        let (_, _, late) = decide(
            Some(&[]),
            &owners,
            Some((&a, "executed", Some(1_000))),
            1_000 + WAITING_LONG_MS + 1,
            false,
        );
        assert!(
            late.starts_with("Approved on-chain, but Hyperliquid hasn't listed the signer yet.")
        );
        let listed = [signer(1, "dialectic-safe")];
        let (state, signers, summary) = decide(
            Some(&listed),
            &owners,
            Some((&a, "executed", Some(1_000))),
            2_000,
            false,
        );
        assert_eq!(state, "registered");
        assert_eq!(signers.len(), 1);
        assert_eq!(signers[0]["owner"], true);
        assert_eq!(
            summary,
            "Registered: dialectic-safe · 0x0101…0101 (your approval key)."
        );
        // Idempotent: a listed wallet in a superseded or absent batch stays registered.
        let (state, _, _) = decide(Some(&listed), &owners, None, 0, false);
        assert_eq!(state, "registered");
        // A listed wallet that is not an owner is shown as such, never hidden.
        let outsider = [signer(7, "x")];
        let (_, _, summary) = decide(Some(&outsider), &owners, None, 0, false);
        assert!(summary.contains("(not one of your approval keys)"));
        // A failed read with a pending batch still reads as registering; without one it is busy.
        let (state, _, _) = decide(
            None,
            &owners,
            Some((&a, "awaiting_owner_execution", None)),
            0,
            false,
        );
        assert_eq!(state, "registering");
        let (state, _, summary) = decide(None, &owners, None, 0, false);
        assert_eq!(state, "read_failed");
        assert!(summary.starts_with("Hyperliquid is busy right now"));
    }

    /// The one reviewed source with a signer step names Orbit's separate Hyperliquid key
    /// (`${config.hyperliquid_signer_address}`). Adding another here means reading its instruction
    /// first: one that names `${config.operator_address}` would register the operator.
    #[test]
    fn only_the_reviewed_signer_step_source_is_accepted() {
        assert_eq!(
            crate::perp_markets::SIGNER_STEP_SOURCES,
            ["dialecticch/hypercore-integrations@4018d7cf092c7604b162fc218585586c13e40d40"]
        );
    }

    /// DIA-3417: Orbit's wallet, however it is named, becomes its separate Hyperliquid key; the
    /// operator is never in a registration and owner wallets are untouched.
    #[test]
    fn the_operator_is_never_in_a_registration() {
        let operator = Address::repeat_byte(0x0a);
        let key = Address::repeat_byte(0x0b);
        let owner = Address::repeat_byte(0x0c);
        let orbit = [key, operator];
        assert!(names_orbit(&[owner, operator], &orbit));
        assert!(names_orbit(&[key], &orbit));
        assert!(!names_orbit(&[owner], &orbit));
        assert_eq!(registered_wallets(&[operator], &orbit, key), vec![key]);
        assert_eq!(
            registered_wallets(&[owner, operator, key], &orbit, key),
            vec![owner, key],
            "named twice, registered once"
        );
        assert_eq!(registered_wallets(&[owner], &orbit, key), vec![owner]);
        for wallets in [vec![operator], vec![owner, operator], vec![key, operator]] {
            assert!(!registered_wallets(&wallets, &orbit, key).contains(&operator));
        }
    }

    #[test]
    fn the_core_account_gate_refuses_missing_warns_unknown_and_passes_existing() {
        assert_eq!(core_account_gate(Some(true)), Ok(None));
        let refused = core_account_gate(Some(false)).unwrap_err();
        assert_eq!(refused, NO_CORE_ACCOUNT);
        assert!(refused.contains("Move some USDC to the trading account first"));
        assert_eq!(core_account_gate(None), Ok(Some(CORE_ACCOUNT_UNCONFIRMED)));
        for text in [
            NO_CORE_ACCOUNT,
            CORE_ACCOUNT_UNCONFIRMED,
            IGNORED_FOR_NO_ACCOUNT,
        ] {
            assert!(!text.contains("0x"), "no addresses or hashes in owner text");
        }
    }

    #[test]
    fn an_ignored_registration_says_why_instead_of_waiting() {
        let owners = [Address::repeat_byte(1)];
        let a = artifact(vec![signer(1, "dialectic-safe")]);
        let (state, _, summary) = decide(
            Some(&[]),
            &owners,
            Some((&a, "executed", Some(1_000))),
            2_000,
            true,
        );
        assert_eq!(
            state, "approved_waiting",
            "the page's state set is unchanged"
        );
        assert_eq!(summary, IGNORED_FOR_NO_ACCOUNT);
        // Once Hyperliquid lists it, the flag no longer matters.
        let listed = [signer(1, "dialectic-safe")];
        let (state, _, _) = decide(
            Some(&listed),
            &owners,
            Some((&a, "executed", Some(1_000))),
            2_000,
            true,
        );
        assert_eq!(state, "registered");
    }
}

#[cfg(test)]
#[path = "hyperliquid_signer_step_tests.rs"]
mod step_tests;

#[cfg(test)]
#[path = "hyperliquid_signer_status_tests.rs"]
mod status_tests;

#[cfg(test)]
mod acceptance_gap_a {
    //! Two security invariants: (1) only Hyperliquid's `extraAgents` can show "Registered", never a
    //! proposal, an executed batch, or EVM success on its own; (2) the pinned action-9 route
    //! rejects any tampered call.
    use super::*;
    fn signer(byte: u8, name: &str) -> route::Signer {
        route::Signer {
            address: Address::repeat_byte(byte),
            name: name.into(),
        }
    }
    fn artifact(signers: Vec<route::Signer>) -> route::Artifact {
        route::Artifact {
            machine: "hyper".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: Address::repeat_byte(9),
            signers,
            preimage: crate::onboard::batch_show::BatchPreimage {
                safe: Address::repeat_byte(9),
                chain_id: 999,
                nonce: 4,
                calls: vec![],
                value_route: true,
            },
            safe_tx_hash: Default::default(),
            tx_builder_json: "{}".into(),
            from_block: 1,
            created_at_ms: 1,
            simulation: "test".into(),
            after_decline: false,
            resumes_line: false,
            replaces: None,
        }
    }

    // (1a) With Hyperliquid listing nothing, NO batch status can produce
    // "registered": a proposal or an executed batch is never proof by itself.
    #[test]
    fn a_proposal_alone_never_registers() {
        let owners = [Address::repeat_byte(1)];
        let a = artifact(vec![signer(1, "dialectic-safe")]);
        for status in [
            "awaiting_owner_execution",
            "executed",
            "superseded",
            "none",
            "garbage",
        ] {
            let (state, _, summary) = decide(
                Some(&[]),
                &owners,
                Some((&a, status, Some(1_000))),
                5_000,
                false,
            );
            assert_ne!(
                state, "registered",
                "status {status} must not read as registered"
            );
            assert!(
                !summary.starts_with("Registered:"),
                "status {status} claimed Registered"
            );
        }
    }

    // (1b) When Hyperliquid can't be read, even an executed batch stays
    // "read_failed" (busy) — it never silently upgrades to approved/registered.
    #[test]
    fn read_failure_hides_even_an_executed_batch() {
        let owners = [Address::repeat_byte(1)];
        let a = artifact(vec![signer(1, "dialectic-safe")]);
        let (state, _, _) = decide(
            None,
            &owners,
            Some((&a, "executed", Some(1_000))),
            5_000,
            false,
        );
        assert_eq!(state, "read_failed");
        // Only an awaiting batch is allowed to say "registering" under a failed read.
        let (state, _, _) = decide(
            None,
            &owners,
            Some((&a, "awaiting_owner_execution", None)),
            0,
            false,
        );
        assert_eq!(state, "registering");
    }

    // (1c) A mixed executed batch de-dupes: the wallet Hyperliquid already lists
    // shows once as registered; the other shows as approved_waiting. No double row.
    #[test]
    fn listed_and_pending_wallets_never_double_count() {
        let owners = [Address::repeat_byte(1), Address::repeat_byte(2)];
        let listed = [signer(1, "a")];
        let a = artifact(vec![signer(1, "a"), signer(2, "b")]);
        let (state, rows, _) = decide(
            Some(&listed),
            &owners,
            Some((&a, "executed", Some(1_000))),
            2_000,
            false,
        );
        // One wallet still pending -> aggregate is approved_waiting; the point is no double row.
        assert_eq!(state, "approved_waiting");
        assert_eq!(
            rows.len(),
            2,
            "one listed + one pending, no duplicate of the listed wallet"
        );
        let a_rows: Vec<_> = rows
            .iter()
            .filter(|r| r["address"] == json!(Address::repeat_byte(1)))
            .collect();
        assert_eq!(a_rows.len(), 1);
        assert_eq!(a_rows[0]["state"], "registered");
        let b_row = rows
            .iter()
            .find(|r| r["address"] == json!(Address::repeat_byte(2)))
            .unwrap();
        assert_eq!(b_row["state"], "approved_waiting");
    }

    // (1d) A superseded or unknown batch is inert: with nothing listed it reads
    // "not_registered"; a listed wallet stays "registered" regardless (idempotent).
    #[test]
    fn superseded_batch_is_inert() {
        let owners = [Address::repeat_byte(1)];
        let a = artifact(vec![signer(1, "a")]);
        for status in ["superseded", "unknown", "none", "reverted"] {
            let (state, _, _) = decide(Some(&[]), &owners, Some((&a, status, None)), 0, false);
            assert_eq!(state, "not_registered", "status {status}");
            let (state, _, _) = decide(
                Some(&[signer(1, "a")]),
                &owners,
                Some((&a, status, None)),
                0,
                false,
            );
            assert_eq!(
                state, "registered",
                "listed stays registered under {status}"
            );
        }
    }

    // (1e) An owner wallet in a still-registering batch keeps its owner flag,
    // and a listed wallet with an empty name renders "unnamed", never blank.
    #[test]
    fn owner_flag_and_unnamed_are_preserved() {
        let owners = [Address::repeat_byte(1)];
        let a = artifact(vec![signer(1, "a")]);
        let (_, rows, _) = decide(
            Some(&[]),
            &owners,
            Some((&a, "awaiting_owner_execution", None)),
            0,
            false,
        );
        assert_eq!(rows[0]["owner"], true);
        let (_, _, summary) = decide(Some(&[signer(1, "")]), &owners, None, 0, false);
        assert!(
            summary.contains("unnamed ·"),
            "empty name must render as unnamed: {summary}"
        );
        assert!(summary.contains("(your approval key)"));
    }

    // (2) The pinned route rejects tampering. Start from a canonical call and
    // mutate one thing at a time; each must be refused.
    #[test]
    fn verify_route_rejects_every_tamper() {
        let good = route::route_calls(&[signer(1, "dialectic-safe")]).unwrap();
        assert_eq!(
            route::verify_route(&good).unwrap(),
            vec![signer(1, "dialectic-safe")]
        );
        // wrong target
        let mut c = good.clone();
        c[0].to = Address::repeat_byte(0x42);
        assert!(route::verify_route(&c).is_err());
        // any value attached
        let mut c = good.clone();
        c[0].value = U256::from(1);
        assert!(route::verify_route(&c).is_err());
        // not a sendRawAction call at all
        let mut c = good.clone();
        c[0].data = vec![0xde, 0xad, 0xbe, 0xef];
        assert!(route::verify_route(&c).is_err());
        // sendRawAction, but the inner action byte 9 -> 8 (not "add API wallet")
        let mut c = good.clone();
        let p = 4 + 32 + 32 + 3; // selector + offset + len, then the 4th prefix byte
        assert_eq!(c[0].data[p], 9);
        c[0].data[p] = 8;
        assert!(
            route::verify_route(&c).is_err(),
            "a non-action-9 payload must be refused"
        );
    }

    // (2b) route_calls itself refuses the malformed batch shapes.
    #[test]
    fn route_calls_refuses_bad_batches() {
        assert!(route::route_calls(&[]).is_err(), "empty");
        let nine: Vec<_> = (1..=9u8).map(|b| signer(b, "w")).collect();
        assert!(route::route_calls(&nine).is_err(), "over eight");
        assert!(
            route::route_calls(&[signer(1, "a"), signer(1, "b")]).is_err(),
            "same wallet twice"
        );
        assert!(
            route::route_calls(&[signer(0, "a")]).is_err(),
            "zero address"
        );
        assert!(
            route::route_calls(&[signer(1, "bad name!")]).is_err(),
            "invalid name"
        );
        assert!(
            route::route_calls(&[signer(1, "-x")]).is_err(),
            "leading dash"
        );
        // The canonical action binds the name: a different name changes the bytes.
        let one = route::action_bytes(&signer(1, "alpha"));
        let two = route::action_bytes(&signer(1, "beta"));
        assert_eq!(&one[..4], &[1, 0, 0, 9]);
        assert_ne!(
            one, two,
            "the wallet name is bound into the action, not free"
        );
    }

    /// `decide` applies expiry; a lapsed wallet is `expired`, not `registered`.
    #[test]
    fn a_lapsed_registration_reads_expired_not_registered() {
        let owner = Address::repeat_byte(1);
        let listed = [route::Signer {
            address: owner,
            name: "s".into(),
        }];
        let standing = Standing {
            lapsed: vec![owner],
            operator: None,
            stopped: false,
            everyone: false,
            step_approved: false,
        };
        let (state, rows, summary) =
            decide_with(Some(&listed), &[owner], None, 0, false, &standing);
        assert_eq!(state, "expired");
        assert_eq!(rows[0]["state"], "expired");
        assert_eq!(summary, crate::hl_agent::SIGNER_EXPIRED_SUMMARY);
    }
}

#[cfg(test)]
#[path = "declined_signer_tests.rs"]
mod declined_signer_tests;
