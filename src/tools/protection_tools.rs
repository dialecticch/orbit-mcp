//! Reviewed end-to-end guardian protection orchestration. Planning never sends;
//! an explicit enable retains the selected source and exact operation identities.
// Needed only by this file's `#[cfg(test)]` submodules (via `use super::*`); the unused-import
// lint does not see through an anonymous trait import (see `Providers::from_settings`).
use super::{Service, onboard_tools::StartAs};
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use crate::{
    pipeline::{self, PipelineCtx},
    watchdog_settings::Identity,
    writes::{self, CallSpec, ExecTarget, ExecuteArgsCore},
};
use alloy::{
    consensus::Transaction,
    network::TransactionResponse,
    primitives::{Address, B256, U256},
    providers::Provider,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

mod top_up_wait;
type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    AlreadyFunded,
    OperatorNative {
        plan_id: B256,
    },
    SafePermission {
        root: B256,
        action: String,
        wrapped: Address,
        amount: U256,
        conversion: Option<writes::guardian_conversion::Conversion>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    call: CallSpec,
    to: Address,
    value: U256,
    data_hash: B256,
    data_bytes: u64,
    fee: U256,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    identity: Identity,
    module: Address,
    chain: String,
    operator: Address,
    guardian: Address,
    native_symbol: String,
    source: Source,
    amount: U256,
    operator_balance: U256,
    reserve: U256,
    shortfall: U256,
    fee: U256,
    gas_price: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gas_bid: Option<u128>,
    steps: Vec<Step>,
    issued_at: i64,
    expires_at: i64,
    reason: String,
    /// The most a refresh of this plan may send under the same approval: the guardian's reserve
    /// priced at the plan's gas ceiling (`gas_price`). Disclosed as `fundingCapBaseUnits`, never
    /// above the approved review's (shown as `approvedCapBaseUnits` when they differ).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    amount_cap: Option<U256>,
    /// The review's own expiry, for its steps other than the conversion swap. `expires_at` is cut to
    /// the swap quote's short life so the plan isn't offered past it; the swap step is held to that,
    /// and the top-up after it is not: a slow swap receipt must not leave the guardian unfunded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steps_expire_at: Option<i64>,
    /// The approved payment this review takes the place of, while that one is still open. It always
    /// needs its own approval, and only one of the two payments can go through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaces: Option<Replaced>,
    /// What the guardian held when this review was made, on its way to [`store`]: a top-up out of the
    /// Safe is refused once it holds more. Never in the plan's own file, which an earlier Orbit must
    /// still read.
    #[serde(skip)]
    guardian_balance: Option<U256>,
    /// This review says that Orbit can close its payment for the network fee once it isn't needed
    /// ([`CLOSABLE`]), so approving it covers that. Absent on reviews from before that sentence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    closable: bool,
}
/// What such a review tells the owner before they approve it.
const CLOSABLE: &str =
    "If this payment is no longer needed, Orbit can close it and pays only the network fee.";
/// A payment to the guardian that is still open.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Replaced {
    /// The saved record it belongs to.
    record: B256,
    /// The revision it was approved under, which the plan goes on showing until this one is approved.
    revision: B256,
    plan_id: B256,
    amount: U256,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    review: Review,
    status: String,
    message: Option<String>,
    completed_steps: usize,
    /// What the agent does right after protection is confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<String>,
    /// The consent this record is covered by, when it is a refresh of an earlier review within
    /// that review's disclosed caps, or once its own review was approved. Absent: the record's own
    /// review, not yet approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consent: Option<Consent>,
    /// Whether protection was started for this enable, once it is approved. Absent before that, and
    /// on a record from an Orbit that didn't keep it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start: Option<Start>,
}
/// The watchdog start an approved enable leads to.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Start {
    /// A start for this enable answered; its first check may still be to come.
    made: bool,
    /// Orbit's own rounds for it so far, and when the next one is due
    /// ([`Service::approved_starts_once`]).
    #[serde(default)]
    rounds: usize,
    #[serde(default)]
    next_at: i64,
    /// The start was made with what the guardian held, while the payment was still open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    payment_open: bool,
    /// Why such a start didn't come about, in the owner's words. The payment stays tracked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
}
/// The pause in seconds before each of Orbit's own rounds for an approved enable whose request ended
/// before protection started. After the last one Orbit reads and starts nothing more by itself.
const START_ROUND_PAUSES_S: [i64; 4] = [60, 120, 300, 900];
/// How long past its due time a plan read still waits for a round.
const START_ROUND_LATE_S: i64 = 120;
impl Start {
    fn approved(now: i64) -> Self {
        Self {
            made: false,
            next_at: now + START_ROUND_PAUSES_S[0],
            ..Self::default()
        }
    }
    /// `rounds` are used up; the next one, if any, waits its pause from `now`.
    fn after(rounds: usize, now: i64) -> Self {
        Self {
            rounds,
            next_at: now + START_ROUND_PAUSES_S.get(rounds).copied().unwrap_or(0),
            ..Self::default()
        }
    }
}
impl Record {
    fn start_made(&self) -> bool {
        self.start.as_ref().is_some_and(|s| s.made)
    }
    /// Funded, and the start this enable leads to is still to be made.
    fn start_to_come(&self) -> bool {
        self.status == "funded" && self.start.as_ref().is_some_and(|s| !s.made)
    }
    /// The payment still isn't confirmed, and Orbit no longer looks for it by itself: its rounds
    /// are used up, or none came in time.
    fn start_checks_ended(&self, now: i64) -> bool {
        self.status == "unknown"
            && self.start.as_ref().is_some_and(|s| {
                !s.made
                    && (s.rounds >= START_ROUND_PAUSES_S.len()
                        || now > s.next_at + START_ROUND_LATE_S)
            })
    }
}
/// Mirrors the credential flow's consent anchor (`credential_tools::Consent`): the original
/// review shown fixes the caps, so refreshes never compound them.
/// Which text the owner approved. Only what that text said is covered by the approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ApprovedText {
    /// The protection plan, with the sentence on closing its payment ([`CLOSABLE`]).
    PlanWithClosing,
    /// The protection plan, without it.
    Plan,
    /// The setup review.
    Setup,
    /// The spending plan.
    SpendingPlan,
    /// Something else the owner approved earlier.
    Other,
}
impl ApprovedText {
    /// `by`: what the owner had approved before this enable, so that nobody was asked about `review`.
    fn of(by: Option<&str>, review: &Review) -> Self {
        match by {
            None if review.closable => Self::PlanWithClosing,
            None => Self::Plan,
            Some("setup_permission" | SETUP_APPROVAL) => Self::Setup,
            Some("spending_plan") => Self::SpendingPlan,
            Some(_) => Self::Other,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    original: Review,
    approved: bool,
    /// What the approval was. Absent: the explicit enable. `setup_approval`: the setup approval,
    /// whose review disclosed this exact plan ([`SetupDisclosure`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_by: Option<String>,
    /// Absent on approvals from before it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<ApprovedText>,
}
/// The revision the owner approves: the original review of the consent
/// that covers this record.
fn consent_revision(record: &Record) -> Result<B256> {
    match &record.consent {
        Some(c) => id(&c.original),
        None => id(&record.review),
    }
}
/// Does a refreshed review stay inside the original consent? Same scope, a
/// native transfer no larger than the disclosed funding cap, no larger fee
/// budget, and a gas price within the original reviewed ceiling. A plan
/// that sends nothing is always within it. Any other source change needs a
/// new approval.
fn within_consent(original: &Review, fresh: &Review) -> bool {
    consent_gap(original, fresh).is_none()
}
/// Which disclosed limit a refresh went past, so the agent can say what
/// really changed. Fees are named before the amount: gas past the reviewed
/// ceiling also raises the amount, and the fees are the cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsentGap {
    /// Scope or funding route differ from what was approved.
    Changed,
    /// The gas price or fee budget went past the reviewed ones.
    Fees,
    /// Gas within the reviewed limits, but the guardian needs more than the
    /// funding cap (it holds less than when the plan was reviewed).
    Amount,
}
fn consent_gap(original: &Review, fresh: &Review) -> Option<ConsentGap> {
    let same = serde_json::to_value(&original.identity).ok()
        == serde_json::to_value(&fresh.identity).ok()
        && original.module == fresh.module
        && original.chain == fresh.chain
        && original.operator == fresh.operator
        && original.guardian == fresh.guardian
        && original.native_symbol == fresh.native_symbol;
    if !same {
        return Some(ConsentGap::Changed);
    }
    match (&original.source, &fresh.source) {
        (_, Source::AlreadyFunded) => {
            (!(fresh.amount.is_zero() && fresh.steps.is_empty())).then_some(ConsentGap::Changed)
        }
        (Source::OperatorNative { .. }, Source::OperatorNative { .. }) => {
            if fresh.fee > original.fee
                || fresh.gas_price > original.gas_price
                || !fresh
                    .gas_bid
                    .is_some_and(|bid| bid > 0 && bid <= original.gas_price)
            {
                Some(ConsentGap::Fees)
            } else if fresh.amount > original.amount_cap.unwrap_or(original.amount) {
                Some(ConsentGap::Amount)
            } else {
                None
            }
        }
        _ => Some(ConsentGap::Changed),
    }
}
/// The funding cap a review under `original`'s consent really uses: its own (the guardian's
/// reserve at its ceiling, twice today's price at most, less what the guardian holds), never
/// above the approved cap. With nothing of its own to send, the approved cap.
fn effective_cap(original: Option<&Review>, own: Option<U256>) -> Option<U256> {
    match (own, original.and_then(|o| o.amount_cap)) {
        (Some(own), Some(approved)) => Some(own.min(approved)),
        (own, approved) => own.or(approved),
    }
}
/// The most one approval of this record can send. Enable sends the record's own amount as it is,
/// or a refresh within its consent, which [`consent_gap`] holds to the original's cap. The amount
/// can be above that cap: a plan outside the setup approval carries that approval's lower cap.
fn most_sent(record: &Record) -> U256 {
    let original = record
        .consent
        .as_ref()
        .map_or(&record.review, |c| &c.original);
    original
        .amount_cap
        .unwrap_or(original.amount)
        .max(record.review.amount)
}
/// The consent a fresh review may inherit from `previous`: only from a
/// review that was never run (`prepared`) for this same scope.
fn carried_anchor(ctx: &PipelineCtx, identity: &Identity, previous: &Record) -> Option<Consent> {
    (previous.status == "prepared" && matches(ctx, identity, &previous.review)).then(|| {
        previous.consent.clone().unwrap_or(Consent {
            original: previous.review.clone(),
            approved: false,
            approved_by: None,
            text: None,
        })
    })
}
/// Save a new prepared record and point `latest` at it. It keeps `anchor`'s
/// consent when the review is within it; otherwise it stands on its own and
/// needs its own approval. Caller holds enable.lock.
fn store(
    ctx: &PipelineCtx,
    identity: &Identity,
    review: Review,
    anchor: Option<Consent>,
) -> Result<(B256, Record)> {
    let consent = anchor.filter(|a| within_consent(&a.original, &review));
    // A quote identical to the unexpired, unsent one this scope already points at is that same
    // plan; no new record is written for it.
    if let Ok(Some((current, record))) = latest(ctx, identity)
        && record.status == "prepared"
        && chrono::Utc::now().timestamp() <= record.review.expires_at
        && same_quote(&record.review, &review)
        && [
            serde_json::to_value(&record.consent).ok(),
            serde_json::to_value(standing_consent(&record)).ok(),
        ]
        .contains(&serde_json::to_value(&consent).ok())
    {
        return Ok((current, record));
    }
    let revision = id(&review)?;
    if let Some(balance) = review.guardian_balance {
        let guardian = review.guardian;
        let held = writes::earlier_top_up::Held { guardian, balance };
        writes::earlier_top_up::save_held(&ctx.settings.state_dir(), revision, held)?;
    }
    let record = Record {
        review,
        status: "prepared".into(),
        message: None,
        completed_steps: 0,
        next: None,
        consent,
        start: None,
    };
    save(&ctx.settings.state_dir(), revision, &record)?;
    crate::watchdog_config::save(
        &key(ctx, identity)?,
        &serde_json::to_vec(&revision).map_err(|_| "Protection identity invalid")?,
    )?;
    prune_expired(&ctx.settings.state_dir(), chrono::Utc::now().timestamp());
    Ok((revision, record))
}
/// The consent a prepared record stands under. One saved without an anchor stands under its own
/// unapproved review: the same consent a refresh of it carries, so a refresh in a later second
/// is still that same plan.
fn standing_consent(record: &Record) -> Consent {
    record.consent.clone().unwrap_or(Consent {
        original: record.review.clone(),
        approved: false,
        approved_by: None,
        text: None,
    })
}
/// Where the review that would take an open payment's place is kept. The open one stays the scope's
/// current record until the new one is approved.
fn offer_path(ctx: &PipelineCtx, identity: &Identity) -> Result<PathBuf> {
    Ok(key(ctx, identity)?.with_extension("offer.json"))
}
fn point(path: &Path, revision: B256) -> Result<()> {
    crate::watchdog_config::save(
        path,
        &serde_json::to_vec(&revision).map_err(|_| "Protection identity invalid")?,
    )
}
/// The offered review that takes the place of the payment sent for `open`, while there is one.
fn offered(ctx: &PipelineCtx, identity: &Identity, open: B256) -> Option<(B256, Record)> {
    let bytes = crate::watchdog_config::read(&offer_path(ctx, identity).ok()?).ok()?;
    let id_: B256 = serde_json::from_slice(&bytes).ok()?;
    let record = load(&ctx.settings.state_dir(), id_).ok()?;
    (record.status == "prepared"
        && matches(ctx, identity, &record.review)
        && record
            .review
            .replaces
            .as_ref()
            .is_some_and(|r| r.record == open))
    .then_some((id_, record))
}
/// A replacement that was approved but never signed changed nothing: the payment it would have
/// replaced is the scope's current one again. Caller holds enable.lock.
fn back_to_open_payment(
    ctx: &PipelineCtx,
    identity: &Identity,
    record: &Record,
) -> Result<Option<(B256, Record)>> {
    let (Some(open), Source::OperatorNative { plan_id }) =
        (&record.review.replaces, &record.review.source)
    else {
        return Ok(None);
    };
    if record.status != "refused" || writes::guardian_funding::attempted(ctx, *plan_id)? {
        return Ok(None);
    }
    let prior = load(&ctx.settings.state_dir(), open.record)?;
    point(&key(ctx, identity)?, open.record)?;
    let _ = std::fs::remove_file(offer_path(ctx, identity)?);
    Ok(Some((open.record, prior)))
}
/// Two quotes are the same plan when only their timing differs. An agent-wallet transfer's own
/// plan id carries its issue time too, so it is compared through the review's amounts, fees and gas.
/// A plan that pays out of the Safe is never the same one: used again, the balance saved with it
/// would be out of date (`writes::earlier_top_up::held_of`).
fn same_quote(a: &Review, b: &Review) -> bool {
    let strip = |r: &Review| {
        let mut r = r.clone();
        r.issued_at = 0;
        r.expires_at = 0;
        if let Source::OperatorNative { plan_id } = &mut r.source {
            *plan_id = B256::ZERO;
        }
        serde_json::to_value(r).ok()
    };
    matches!(
        (&a.source, &b.source),
        (Source::AlreadyFunded, Source::AlreadyFunded)
            | (Source::OperatorNative { .. }, Source::OperatorNative { .. })
    ) && strip(a).is_some()
        && strip(a) == strip(b)
}
/// Removes plans that were never run and whose quote has expired. A plan any scope still
/// points at, or whose review is the approval such a plan carries, is kept, and so is every plan
/// that ran. Best effort: a record that can't be read is left alone. Caller holds enable.lock.
fn prune_expired(state: &Path, now: i64) {
    let plans = dir(state);
    let mut keep = std::collections::BTreeSet::new();
    if let Ok(pointers) = std::fs::read_dir(plans.join("latest")) {
        for entry in pointers.flatten() {
            let p = entry.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if !name.ends_with(".json") || name.ends_with(".last-enable.json") {
                continue;
            }
            let Some(id_) = crate::watchdog_config::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice::<B256>(&b).ok())
            else {
                continue;
            };
            keep.insert(id_);
            if let Ok(record) = load(state, id_)
                && let Ok(anchor) = consent_revision(&record)
            {
                keep.insert(anchor);
            }
        }
    }
    let Ok(entries) = std::fs::read_dir(&plans) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(id_) = p
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(|h| format!("0x{h}").parse::<B256>().ok())
        else {
            continue;
        };
        if keep.contains(&id_) {
            continue;
        }
        if let Ok(record) = load(state, id_)
            && record.status == "prepared"
            && now > record.review.expires_at
        {
            let _ = std::fs::remove_file(&p);
            writes::earlier_top_up::forget_held(state, id_);
        }
    }
}
#[derive(Debug, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnableArgs {
    pub identity: Identity,
    #[schemars(with = "crate::tools::arg_schema::Bytes32")]
    pub revision: B256,
    /// Only for a plan's `offer`, once the user has seen its new amount and said yes: the offer's
    /// `replaces.revision`. Leave it out otherwise.
    #[schemars(with = "Option<crate::tools::arg_schema::Bytes32>")]
    pub replaces: Option<B256>,
    /// Only when `close_payment` says `not_needed`, once the user agreed: its `feeMaxBaseUnits`, the
    /// most closing the earlier payment may cost. Leave it out otherwise.
    #[schemars(with = "Option<String>")]
    pub close_fee_max: Option<U256>,
}
/// An enable that leaves out part of the Safe's identity is refused with the exact field names
/// it is missing, not a bare decode error.
impl<'de> Deserialize<'de> for EnableArgs {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawIdentity {
            safe: Option<String>,
            expected_safe: Option<Address>,
            expected_chain_id: Option<u64>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            identity: Option<RawIdentity>,
            revision: Option<B256>,
            replaces: Option<B256>,
            close_fee_max: Option<String>,
        }
        let raw = Raw::deserialize(d)?;
        let close_fee_max = raw
            .close_fee_max
            .map(|v| U256::from_str_radix(&v, 10))
            .transpose()
            .map_err(|_| {
                serde::de::Error::custom(
                    "close_fee_max must be the feeMaxBaseUnits shown, as a decimal string",
                )
            })?;
        let identity = raw.identity.unwrap_or(RawIdentity {
            safe: None,
            expected_safe: None,
            expected_chain_id: None,
        });
        let missing: Vec<&str> = [
            ("identity.safe", identity.safe.is_none()),
            ("identity.expected_safe", identity.expected_safe.is_none()),
            (
                "identity.expected_chain_id",
                identity.expected_chain_id.is_none(),
            ),
            ("revision", raw.revision.is_none()),
        ]
        .into_iter()
        .filter_map(|(name, absent)| absent.then_some(name))
        .collect();
        match (
            identity.safe,
            identity.expected_safe,
            identity.expected_chain_id,
            raw.revision,
        ) {
            (Some(safe), Some(expected_safe), Some(expected_chain_id), Some(revision)) => {
                Ok(Self {
                    identity: Identity {
                        safe,
                        expected_safe,
                        expected_chain_id,
                    },
                    revision,
                    replaces: raw.replaces,
                    close_fee_max,
                })
            }
            _ => Err(serde::de::Error::custom(missing_fields_words(&missing))),
        }
    }
}
fn missing_fields_words(missing: &[&str]) -> String {
    format!(
        "enable_guardian_protection is missing {}. Pass the identity and revision exactly as get_protection_plan shows them; nothing was sent.",
        missing.join(", ")
    )
}
/// Which part of the identity no longer matches this Safe's saved plan, by the argument's own name.
fn identity_gap(ctx: &PipelineCtx, identity: &Identity, r: &Review) -> &'static str {
    let Some(cfg) = ctx.settings.machines.get(&identity.safe) else {
        return "safe";
    };
    if identity.safe != r.identity.safe {
        "safe"
    } else if identity.expected_safe != r.identity.expected_safe
        || cfg.safe != identity.expected_safe
    {
        "expected_safe"
    } else if identity.expected_chain_id != r.identity.expected_chain_id
        || crate::chain::chain_id_for(&cfg.chain) != Some(identity.expected_chain_id)
    {
        "expected_chain_id"
    } else {
        "the Safe's module, guardian or agent wallet"
    }
}
fn scope_changed(ctx: &PipelineCtx, identity: &Identity, r: &Review) -> String {
    format!(
        "Protection scope changed ({} does not match this plan); review its current identity with get_protection_plan",
        identity_gap(ctx, identity, r)
    )
}
fn dir(state: &Path) -> PathBuf {
    state.join("protection-plans")
}
fn path(state: &Path, id: B256) -> PathBuf {
    dir(state).join(format!("{id:x}.json"))
}
fn id(review: &Review) -> Result<B256> {
    serde_json::to_vec(review)
        .map(alloy::primitives::keccak256)
        .map_err(|_| "Protection review is invalid".into())
}
fn key(ctx: &PipelineCtx, identity: &Identity) -> Result<PathBuf> {
    let p = ctx
        .settings
        .machines
        .get(&identity.safe)
        .ok_or("Safe unavailable")?;
    let guardian = crate::settings::guardian_address_for(p, &ctx.settings.state_dir())
        .ok_or("Guardian identity unavailable")?
        .address;
    Ok(dir(&ctx.settings.state_dir()).join("latest").join(format!(
        "{:x}.json",
        alloy::primitives::keccak256(format!(
            "{}:{}:{}",
            identity.expected_chain_id,
            ctx.operator.ok_or("Operator unavailable")?,
            guardian
        ))
    )))
}
fn save(state: &Path, id_: B256, record: &Record) -> Result<()> {
    if id(&record.review)? != id_ {
        return Err("Protection review changed".into());
    }
    crate::watchdog_config::save(
        &path(state, id_),
        &serde_json::to_vec(record).map_err(|_| "Protection record invalid")?,
    )?;
    std::fs::File::open(dir(state))
        .and_then(|f| f.sync_all())
        .map_err(|_| "Protection directory persistence is unverified".into())
}
fn load(state: &Path, id_: B256) -> Result<Record> {
    let bytes = crate::watchdog_config::read(&path(state, id_))?;
    let record: Record =
        serde_json::from_slice(&bytes).map_err(|_| "Protection record unavailable")?;
    if ![
        "prepared",
        "running",
        "unknown",
        "funded",
        FUNDED_WATCHDOG_FAILED,
        "confirmed",
        "refused",
    ]
    .contains(&record.status.as_str())
        || record.completed_steps > record.review.steps.len()
    {
        return Err("Protection lifecycle record is invalid".into());
    }
    if id(&record.review)? != id_ {
        return Err("Protection review identity changed".into());
    }
    Ok(record)
}
/// Whether protection was started for this Safe or a review of it can still be used. A record that
/// can't be read is an error, never "none".
pub(crate) fn has_plan_for(state: &Path, chain_id: u64, safe: Address) -> Result<bool> {
    let entries = match std::fs::read_dir(dir(state)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("Protection history unavailable".into()),
    };
    for entry in entries {
        let path = entry.map_err(|_| "Protection history unavailable")?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let record: Record = serde_json::from_slice(&crate::watchdog_config::read(&path)?)
            .map_err(|_| "Protection record unavailable")?;
        let names_it = record.review.identity.expected_safe == safe
            && record.review.identity.expected_chain_id == chain_id;
        let over = match record.status.as_str() {
            "prepared" => chrono::Utc::now().timestamp() > record.review.expires_at,
            "refused" => true,
            _ => false,
        };
        if names_it && !over {
            return Ok(true);
        }
    }
    Ok(false)
}
fn latest(ctx: &PipelineCtx, identity: &Identity) -> Result<Option<(B256, Record)>> {
    let p = key(ctx, identity)?;
    match std::fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Protection history unavailable".into()),
        Ok(_) => {
            let id_ = serde_json::from_slice(&crate::watchdog_config::read(&p)?)
                .map_err(|_| "Protection history invalid")?;
            Ok(Some((id_, load(&ctx.settings.state_dir(), id_)?)))
        }
    }
}
fn matches(ctx: &PipelineCtx, identity: &Identity, r: &Review) -> bool {
    let Some(cfg) = ctx.settings.machines.get(&identity.safe) else {
        return false;
    };
    identity.safe == r.identity.safe
        && identity.expected_safe == r.identity.expected_safe
        && identity.expected_chain_id == r.identity.expected_chain_id
        && cfg.safe == identity.expected_safe
        && cfg.module == r.module
        && cfg.chain == r.chain
        && crate::chain::chain_id_for(&cfg.chain) == Some(identity.expected_chain_id)
        && ctx.operator == Some(r.operator)
        && crate::settings::guardian_address_for(cfg, &ctx.settings.state_dir())
            .is_some_and(|g| g.address == r.guardian)
}
fn public(id_: B256, record: &Record, prior: Option<(B256, &str)>) -> Value {
    let r = &record.review;
    let (route, source) = if !r.shortfall.is_zero() {
        ("operator_recovery", r.operator)
    } else {
        match &r.source {
            Source::AlreadyFunded => ("already_funded", r.operator),
            Source::OperatorNative { .. } => ("operator_native", r.operator),
            Source::SafePermission { .. } => ("safe_permission", r.identity.expected_safe),
        }
    };
    let conversion = match &r.source {
        Source::SafePermission {
            conversion: Some(c),
            ..
        } => Some(
            json!({"asset":"WETH","amount":crate::tools::write_tools::raw_amount_to_human(&c.required_output_raw,18).unwrap_or_default(),"input_asset":"USDC","input_amount_raw":c.input_amount_raw.to_string(),"minimum_output_raw":c.minimum_output_raw.to_string()}),
        ),
        _ => None,
    };
    let last = prior.unwrap_or((
        id_,
        match record.status.as_str() {
            "running" | "unknown" => "unknown",
            "confirmed" => "confirmed",
            // Turned off by a person: paid as approved, and its own `next` says it is off.
            "funded" if record.start_made() || record.next.as_deref() == Some(TURNED_OFF_NEXT) => {
                "confirmed"
            }
            "funded" if record.start_to_come() => "unknown",
            // Paid, and nothing says that protection was ever started.
            "funded" => WATCHDOG_START_FAILED_OUTCOME,
            // Funded, but the watchdog didn't start: the agent reads this, so never "confirmed".
            FUNDED_WATCHDOG_FAILED => WATCHDOG_START_FAILED_OUTCOME,
            "refused" => "refused",
            _ => "none",
        },
    ));
    // The revision shown is the consent's, so a refresh within the approved caps keeps the
    // revision that was approved.
    let revision = consent_revision(record).unwrap_or(id_);
    let last = if last.0 == id_ {
        (revision, last.1)
    } else {
        last
    };
    // The cap shown is the one this review really uses, never above the approved one, which is
    // shown beside it when they differ.
    let original = record.consent.as_ref().map(|c| &c.original);
    let cap = effective_cap(original, r.amount_cap);
    let approved_cap = original
        .and_then(|o| o.amount_cap)
        .filter(|a| Some(*a) != cap);
    let mut value = json!({"scope":{"safe":r.identity.safe,"chain":r.chain,"chainId":r.identity.expected_chain_id,"address":r.identity.expected_safe},
  // The figures the owner reads, plain and rounded up; the exact base units stay in the
  // technical fields below.
  "plain":plain_figures(r, cap, most_sent(record)),
  "revision":revision,"approved":record.consent.as_ref().is_some_and(|c| c.approved),
  "fundingCapBaseUnits":cap.map(|c| c.to_string()),"available":r.shortfall.is_zero()&&record.status=="prepared"&&chrono::Utc::now().timestamp()<=r.expires_at,
  "reason":record.message.as_deref().unwrap_or(&r.reason),"route":route,"sourceAddress":source,"guardianAddress":r.guardian,"nativeSymbol":r.native_symbol,
  "amountBaseUnits":r.amount.to_string(),"operatorBalanceBaseUnits":r.operator_balance.to_string(),"operatorReserveBaseUnits":r.reserve.to_string(),"estimatedFeeBaseUnits":r.fee.to_string(),
  "operatorFunding":if r.shortfall.is_zero(){Value::Null}else{json!({"address":r.operator,"shortfallBaseUnits":r.shortfall.to_string()})},"conversion":conversion,
  "expires_at":r.expires_at,
  // A sending plan is sized at today's gas price; say when to re-quote.
  "gas_price_note":(!r.amount.is_zero()).then(|| writes::operator_native::gas_price_note(r.expires_at)),
  // The plan's ceiling is twice the price it was made at.
  "fees_unusually_high":(!r.amount.is_zero()).then(|| crate::setup::high_fees_protection_note(&r.chain, r.gas_price / 2)).flatten(),
  "lastEnable":last.1,"lastEnableRevision":last.0,"completion_confirmed":record.status=="confirmed",
  "next":match record.status.as_str() {"funded" if record.start_to_come()&&record.next.as_deref()!=Some(TURNED_OFF_NEXT)=>Some(START_COMING_NEXT),"funded" if record.next.as_deref()==Some(TURNED_OFF_NEXT)=>Some(TURNED_OFF_NEXT),"funded"=>Some(AWAITING_CYCLE_NEXT),"confirmed"|"refused"|"prepared"|FUNDED_WATCHDOG_FAILED=>record.next.as_deref(),_=>None},
  // Also when the last enable funded the guardian but its watchdog did not start, read from a
  // fresh plan that has not run yet.
  "watchdog_start_failed":record.status==FUNDED_WATCHDOG_FAILED||last.1==WATCHDOG_START_FAILED_OUTCOME,
  "watchdog_not_answering":record.status==FUNDED_WATCHDOG_FAILED&&record.message.as_deref()==Some(WATCHDOG_NOT_ANSWERING)});
    if let Some(open) = &r.replaces {
        let amount =
            crate::tools::write_tools::raw_amount_to_human(&open.amount, 18).unwrap_or_default();
        value["replaces"] = json!({"revision": open.revision, "amountBaseUnits": open.amount.to_string(),
            "amount": amount, "words": format!(
                "This replaces the earlier payment of {amount} {}. Only one of the two can go through.",
                r.native_symbol)});
    }
    if r.closable {
        value["closing"] = json!(CLOSABLE);
    }
    // Started with what the guardian held, or tried to, while the payment is still tracked.
    if record.status == "unknown"
        && let Some(start) = &record.start
    {
        if start.payment_open {
            value["payment_open"] = json!(true);
            value["reason"] = json!(STARTED_PAYMENT_OPEN);
            value["next"] = json!(AWAITING_CYCLE_NEXT);
        } else if let Some(why) = &start.failed {
            value["watchdog_start_failed"] = json!(true);
            value["reason"] = json!(why);
            value["next"] = json!(START_FAILED_PAYMENT_OPEN_NEXT);
        }
    }
    if let Some(a) = approved_cap {
        value["approvedCapBaseUnits"] = json!(a.to_string());
    }
    // Never a silent end: the outcome stays open, and the answer says that protection is off.
    if record.start_checks_ended(chrono::Utc::now().timestamp())
        && record.start.as_ref().is_some_and(|s| s.failed.is_none())
    {
        value["start_checks_ended"] = json!(true);
        value["reason"] = json!(START_CHECKS_ENDED);
        value["next"] = json!(START_CHECKS_ENDED_NEXT);
    }
    if record.status == "refused" {
        let (code, words) = refusal(record.message.as_deref(), r.identity.expected_chain_id);
        value["refusal"] = record
            .message
            .as_deref()
            .and_then(crate::writes::nonce_slot::refusal_data)
            .unwrap_or_else(|| json!({"code": code, "owner_words": words}));
    }
    value
}

/// The owner's sentence when the plan they approved was replaced by another.
pub(crate) const PLAN_CHANGED_WORDS: &str =
    "The protection plan changed since you approved it. Approve it again.";
/// The agent wallet can't pay the transfer and keep its reserve.
pub(crate) const AGENT_WALLET_SHORT_WORDS: &str = "Your agent's wallet needs a little more for \
     network fees before protection can turn on. Nothing was sent.";
/// The transfer to the guardian was mined and reverted.
pub(crate) const TRANSFER_REVERTED_WORDS: &str = "The transfer to your protection wallet didn't \
     go through, so protection isn't on yet. Approve it again to try once more.";
/// Any other refusal.
pub(crate) const NOT_TURNED_ON_WORDS: &str =
    "Protection couldn't be turned on just now. Check again in a moment.";
/// Enable reached an expired quote.
const QUOTE_EXPIRED: &str = "Protection quote expired; review a fresh plan";
/// Enable reached a plan whose agent wallet still needs its displayed gas.
const AGENT_NEEDS_GAS: &str =
    "The agent needs its displayed gas funding before protection can turn on";

/// The stable code and the owner's sentence for why protection was not turned on: the run's
/// own reason, or the error enable answered with. `code` is what the agent and the page branch
/// on; the sentence is relayed as it stands.
pub(crate) fn refusal(reason: Option<&str>, chain_id: u64) -> (&'static str, String) {
    use writes::guardian_funding as gf;
    let Some(reason) = reason else {
        return ("protection_not_turned_on", NOT_TURNED_ON_WORDS.into());
    };
    if reason == SUPERSEDED || reason == QUOTE_EXPIRED || reason.ends_with("review a fresh plan") {
        ("protection_plan_changed", PLAN_CHANGED_WORDS.into())
    } else if reason == PAYMENT_GAVE_WAY {
        ("protection_payment_gave_way", PAYMENT_GAVE_WAY.into())
    } else if reason == AGENT_NEEDS_GAS || reason.starts_with(gf::FUND_OPERATOR) {
        (
            "protection_agent_wallet_short",
            AGENT_WALLET_SHORT_WORDS.into(),
        )
    } else if reason == gf::REVERTED || reason == SAFE_STEP_REVERTED {
        (
            "protection_transfer_reverted",
            TRANSFER_REVERTED_WORDS.into(),
        )
    } else if reason == TOP_UP_UNANSWERED {
        ("protection_top_up_unanswered", reason.into())
    } else if let Some(code) = earlier_top_up_code(reason) {
        (code, reason.into())
    } else if reason == NEEDS_GAS_AGAIN {
        ("protection_needs_gas_again", NEEDS_GAS_AGAIN.into())
    } else if reason == gf::GAS_ON_ITS_WAY || reason == PLAN_PAYS_GUARDIAN {
        (
            "protection_waiting_for_gas",
            waiting_for_gas_words(chain_id),
        )
    } else if let Some(held) = crate::writes::nonce_slot::refusal_data(reason) {
        (
            crate::writes::nonce_slot::CODE,
            held["owner_words"].as_str().unwrap_or_default().into(),
        )
    } else if reason.starts_with(BUSY) {
        ("protection_busy", NOT_TURNED_ON_WORDS.into())
    } else {
        ("protection_not_turned_on", NOT_TURNED_ON_WORDS.into())
    }
}
/// The code of a payment that wasn't signed because of an earlier top-up, on every route.
pub(crate) fn earlier_top_up_code(reason: &str) -> Option<&'static str> {
    use writes::earlier_top_up::{TOP_UP_ARRIVED, TOP_UP_UNREAD, TOP_UP_WAITS};
    match reason {
        TOP_UP_WAITS => Some("protection_top_up_unsettled"),
        TOP_UP_ARRIVED => Some("protection_top_up_arrived"),
        TOP_UP_UNREAD => Some("protection_top_up_unchecked"),
        _ => None,
    }
}
/// Whether an earlier top-up may still arrive or couldn't be checked: the next attempt decides again.
fn top_up_undecided(reason: &str) -> bool {
    use writes::earlier_top_up::{TOP_UP_UNREAD, TOP_UP_WAITS};
    [TOP_UP_WAITS, TOP_UP_UNREAD].contains(&reason)
}
/// The owner's sentence while protection waits for gas on its way.
pub(crate) fn waiting_for_gas_words(chain_id: u64) -> String {
    let network = crate::kit_chain::network_by_id(chain_id)
        .map(|n| crate::kit_chain::display_name(n.key))
        .unwrap_or_else(|| "this network".into());
    format!("Protection is waiting for gas on {network}. Once it arrives, you can turn it on.")
}
/// One native amount for the owner (e.g. "0.000751 ETH"): a few significant digits, rounded UP
/// so nothing is understated, with the network's own unit.
fn plain_native(v: U256, symbol: &str) -> String {
    let text = crate::tools::credential_tools::credential_setup_step::plain_eth(&Value::String(
        v.to_string(),
    ))
    .unwrap_or_else(|| v.to_string());
    format!("{text} {symbol}")
}
/// The plan's owner-facing figures: what is sent, the fee, the reserve the agent keeps, and the
/// most a refresh may send under the same approval. `atMost` is the most this approval can send,
/// `most` ([`most_sent`]); null when nothing is sent.
fn plain_figures(r: &Review, cap: Option<U256>, most: U256) -> Value {
    let s = r.native_symbol.as_str();
    json!({
        "amount": plain_native(r.amount, s),
        "estimatedFee": plain_native(r.fee, s),
        "operatorReserve": plain_native(r.reserve, s),
        "fundingCap": cap.map(|c| plain_native(c, s)),
        "atMost": (!r.amount.is_zero()).then(|| plain_native(most, s)),
        "shortfall": (!r.shortfall.is_zero()).then(|| plain_native(r.shortfall, s)),
    })
}
/// Whether the guardian of a plan that sends gas already holds its full reserve at the current
/// gas price. Read live; any failed read is `false` (the plan stands, and its own send path checks again).
async fn guardian_funded_now(ctx: &PipelineCtx, r: &Review) -> bool {
    if r.amount.is_zero() {
        return false;
    }
    let Ok(provider) = ctx.providers.get(&r.chain) else {
        return false;
    };
    let read = async {
        let balance = provider.get_balance(r.guardian).await.ok()?;
        let price = crate::setup::going_fee_per_gas(provider).await.ok()?;
        Some(
            crate::setup::guardian_reserve(balance, crate::setup::top_up_price(price, r.gas_bid))
                == crate::setup::GasReserve::Funded,
        )
    };
    tokio::time::timeout(crate::owner::needs_sources::OWNER_READ_TIMEOUT, read)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Whether the agent-wallet payment of `r` was certainly never signed; unreadable counts as signed.
fn nothing_signed(ctx: &PipelineCtx, r: &Review) -> bool {
    matches!(&r.source, Source::OperatorNative { plan_id }
        if matches!(writes::guardian_funding::attempted(ctx, *plan_id), Ok(false)))
}

/// Whether the guardian can start protection as it is ([`crate::setup::protection_can_start`]), at
/// its balance and the gas price read now, never at an earlier plan's price. `None` when either
/// can't be read (a price of zero is not a price): neither enough nor empty.
async fn can_start_now(ctx: &PipelineCtx, r: &Review) -> Option<bool> {
    let provider = ctx.providers.get(&r.chain).ok()?;
    let read = async {
        let balance = provider.get_balance(r.guardian).await.ok()?;
        let price = provider.get_gas_price().await.ok()?;
        (price != 0).then(|| crate::setup::protection_can_start(balance, price))
    };
    tokio::time::timeout(crate::owner::needs_sources::OWNER_READ_TIMEOUT, read)
        .await
        .ok()
        .flatten()
}
/// The guardian's gas couldn't be read before starting protection with what it holds.
pub(crate) const GUARDIAN_GAS_UNREAD: &str = "Orbit couldn't check the gas in your protection wallet just now, so protection isn't on yet. Nothing was sent. Try again in a minute.";

/// The approval source when the owner's setup approval covers it.
pub(crate) const SETUP_APPROVAL: &str = "setup_approval";

/// The limits the owner's setup review discloses for the protection turned on once the setup
/// has run: the most sent to the guardian, the fee budget, the gas ceiling, and the scope (Safe,
/// network, guardian, agent wallet). After the setup runs, a fresh plan is enabled only when it
/// stays inside every one of them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct SetupLimits {
    safe: String,
    expected_safe: Address,
    chain_id: u64,
    guardian: Address,
    operator: Address,
    cap: U256,
    fee_budget: U256,
    gas_ceiling: u128,
    native_symbol: String,
}
impl SetupLimits {
    /// The value the owner's acknowledgement binds (with the batch digest). `None` when the limits
    /// can't be serialized: then no line is shown.
    fn hash(&self) -> Option<B256> {
        serde_json::to_vec(&("orbit-setup-protection-limits-v1", self))
            .ok()
            .map(alloy::primitives::keccak256)
    }
    /// The plain line: the cap plus the fee budget, both rounded up.
    fn words(&self) -> String {
        // The same rounding as the spending plan's lines (up, to four decimals), so the same figure
        // reads the same everywhere.
        format!(
            "Orbit also turns on protection: up to {} {} from your agent's wallet to its protection wallet, plus network fees of at most {} {}.",
            crate::onboard::quick_setup::four_decimals(self.cap),
            self.native_symbol,
            crate::onboard::quick_setup::four_decimals(self.fee_budget),
            self.native_symbol
        )
    }
    /// Whether a fresh plan stays inside these limits; the gap when not.
    fn cover(&self, r: &Review) -> std::result::Result<(), ConsentGap> {
        let scope = r.identity.safe == self.safe
            && r.identity.expected_safe == self.expected_safe
            && r.identity.expected_chain_id == self.chain_id
            && r.guardian == self.guardian
            && r.operator == self.operator
            && r.native_symbol == self.native_symbol
            && matches!(r.source, Source::OperatorNative { .. })
            && r.shortfall.is_zero();
        if !scope {
            return Err(ConsentGap::Changed);
        }
        if r.fee > self.fee_budget
            || r.gas_price > self.gas_ceiling
            || r.gas_bid.is_none_or(|b| b == 0 || b > self.gas_ceiling)
        {
            return Err(ConsentGap::Fees);
        }
        if r.amount > self.cap {
            return Err(ConsentGap::Amount);
        }
        Ok(())
    }
}

/// What the owner's setup review showed about protection, bound to that setup batch's digest.
/// First write wins for a digest, so the figures shown never change.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupDisclosure {
    digest: B256,
    limits: SetupLimits,
}
impl SetupDisclosure {
    /// The page/agent view. `protection_revision` is the hash of the limits: the value the
    /// acknowledgement sends back.
    fn public(&self) -> Option<Value> {
        let l = &self.limits;
        Some(json!({
            "words": l.words(),
            "protection_revision": l.hash()?,
            "setup_digest": self.digest,
            "cap_base_units": l.cap.to_string(),
            "fee_budget_base_units": l.fee_budget.to_string(),
            "gas_ceiling_wei": l.gas_ceiling.to_string(),
            "native_symbol": l.native_symbol,
            "guardian": l.guardian.to_checksum(None),
            "agent_wallet": l.operator.to_checksum(None),
        }))
    }
}
fn disclosure_dir(state: &Path, machine: &str) -> PathBuf {
    state
        .join("protection-setup-consent")
        .join(alloy::primitives::hex::encode(machine))
}
fn disclosure_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    disclosure_dir(state, machine).join(format!("{digest:x}.json"))
}
fn load_disclosure(state: &Path, machine: &str, digest: B256) -> Option<SetupDisclosure> {
    let d: SetupDisclosure =
        serde_json::from_slice(&std::fs::read(disclosure_path(state, machine, digest)).ok()?)
            .ok()?;
    (d.digest == digest && d.limits.safe == machine).then_some(d)
}

/// The owner's acknowledgement, written only by the owner page's route, holding the exact
/// disclosure it confirmed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerAck {
    disclosure: SetupDisclosure,
    at: i64,
}
fn ack_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    disclosure_dir(state, machine).join(format!("{digest:x}.owner-ack.json"))
}
/// Written once the owner's setup approval has been used for protection's first enable on this
/// batch. After that the setup consent covers nothing more: later top-ups follow the usual approval rules.
fn used_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    disclosure_dir(state, machine).join(format!("{digest:x}.used.json"))
}
/// Written when every attempt to turn protection on under the setup approval ended without an
/// answer and nothing was sent. From then on that approval turns nothing on by itself: the plan no
/// longer names it, so the owner page shows its usual "Turn on protection." step at once.
fn gave_up_path(state: &Path, machine: &str, digest: B256) -> PathBuf {
    disclosure_dir(state, machine).join(format!("{digest:x}.gave-up.json"))
}
/// Whether the automatic attempts under that approval gave up. Anything but a clean "absent"
/// counts as given up (the owner is asked).
fn setup_attempts_gave_up(state: &Path, machine: &str, digest: B256) -> bool {
    !matches!(
        std::fs::symlink_metadata(gave_up_path(state, machine, digest)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    )
}
/// Whether that one-time consent was already used. Anything but a clean "absent" counts as used
/// (fail closed).
fn setup_consent_used(state: &Path, machine: &str, digest: B256) -> bool {
    !matches!(
        std::fs::symlink_metadata(used_path(state, machine, digest)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    )
}
/// The consent for `digest`: the saved disclosure AND the owner's acknowledgement of exactly it
/// (same digest and limits). An agent-only disclosure is never consent; any difference voids it.
fn owner_consent(state: &Path, machine: &str, digest: B256) -> Option<SetupDisclosure> {
    let d = load_disclosure(state, machine, digest)?;
    let ack: OwnerAck =
        serde_json::from_slice(&std::fs::read(ack_path(state, machine, digest)).ok()?).ok()?;
    (ack.disclosure == d).then_some(d)
}

impl Service {
    /// The limits the executed first setup of `machine` carries with the owner's acknowledgement, when there are any.
    fn setup_limits(&self, machine: &str) -> Option<SetupLimits> {
        let digest = self.executed_first_setup_digest(machine)?;
        let state = self.settings().state_dir();
        // One enable only, never a standing approval; none once its automatic attempts gave up.
        if setup_consent_used(&state, machine, digest)
            || setup_attempts_gave_up(&state, machine, digest)
            || self.waited_top_ups(machine, digest) != top_up_wait::Waited::Nothing
        {
            return None;
        }
        owner_consent(&state, machine, digest).map(|d| d.limits)
    }

    /// Marks the setup consent for batch `digest` of `machine` as used, before anything is sent
    /// under it. Already used, or a failed write, refuses the enable (fail closed). Returns the
    /// record it wrote, which no other attempt writes ([`Self::take_back_setup_consent`]).
    fn use_setup_consent(&self, machine: &str, digest: B256) -> Result<Vec<u8>> {
        let state = self.settings().state_dir();
        if setup_consent_used(&state, machine, digest) {
            return Err(
                "The approval given with your setup was already used; nothing was sent.".into(),
            );
        }
        let written = serde_json::to_vec(
            &json!({"at": chrono::Utc::now().timestamp(), "attempt": B256::random()}),
        )
        .map_err(|_| "Record invalid")?;
        crate::perms::write_private(&used_path(&state, machine, digest), &written)
            .map_err(|_| "Orbit couldn't record using your setup approval; nothing was sent.")?;
        Ok(written)
    }

    /// Takes back exactly the use `written` by this attempt, after a refusal with nothing signed.
    /// `false` when the record is another one or can't be read or removed: it stays used. Caller
    /// holds the enable.lock it was written under.
    fn take_back_setup_consent(&self, machine: &str, digest: B256, written: &[u8]) -> bool {
        let used = used_path(&self.settings().state_dir(), machine, digest);
        std::fs::read(&used).is_ok_and(|now| now == written) && std::fs::remove_file(&used).is_ok()
    }

    /// Once protection is on for `machine` after its setup ran, however it came on, the setup
    /// approval for batch `digest` is spent. Best effort: an existing marker stays; a failed write is
    /// retried at the next step that finds protection on.
    fn spend_setup_consent(&self, machine: &str, digest: B256) {
        let state = self.settings().state_dir();
        if setup_consent_used(&state, machine, digest)
            || !disclosure_path(&state, machine, digest).exists()
        {
            return;
        }
        let _ = crate::perms::write_private(
            &used_path(&state, machine, digest),
            &serde_json::to_vec(
                &json!({"at": chrono::Utc::now().timestamp(), "spent_by": "protection_on"}),
            )
            .unwrap_or_default(),
        );
    }

    /// Whether a reviewed plan is covered by the owner's setup approval (acknowledged limits of the executed setup).
    fn covered_by_setup(&self, review: &Review) -> bool {
        // Taking an open payment's place always needs its own approval.
        review.replaces.is_none()
            && self
                .setup_limits(&review.identity.safe)
                .is_some_and(|l| l.cover(review).is_ok())
    }

    /// The owner's acknowledgement of the protection line shown on their setup review. Called only
    /// from the owner page's authenticated, same-origin route, never from an agent tool. It binds the
    /// setup batch digest and the hash of the disclosed limits (`protection_revision`). Refused when
    /// no line was shown for that batch, the hash differs, or the first setup already ran.
    pub(crate) fn record_owner_protection_ack(
        &self,
        machine: &str,
        digest: B256,
        revision: B256,
    ) -> Result<Value> {
        let state = self.settings().state_dir();
        let d = load_disclosure(&state, machine, digest).ok_or(
            "No protection line was shown for this setup, so there is nothing to confirm.",
        )?;
        if d.limits.hash() != Some(revision) {
            return Err(
                "This protection line isn't the one shown for this setup. Reload the page.".into(),
            );
        }
        if self.executed_first_setup_digest(machine).is_some() {
            return Err("This setup already ran; turn protection on from its own step.".into());
        }
        let ack = OwnerAck {
            disclosure: d,
            at: chrono::Utc::now().timestamp(),
        };
        crate::perms::write_private(
            &ack_path(&state, machine, digest),
            &serde_json::to_vec(&ack).map_err(|_| "Acknowledgement invalid")?,
        )
        .map_err(|_| "The acknowledgement couldn't be saved. Nothing changed; try again.")?;
        Ok(json!({"recorded": true, "protection_revision": revision, "setup_digest": digest}))
    }

    /// The protection line for a first setup review with digest `digest`, saved once and bound to
    /// that digest. Created only for a new review (`create`). The limits come from the pre-setup
    /// rule a spending plan uses (`guardian_funding::pre_setup_caps`), which needs no module yet.
    /// `None` when the guardian needs nothing or a figure can't be read. Showing it is never
    /// consent: see [`Service::record_owner_protection_ack`].
    pub(crate) async fn disclose_protection_for_setup(
        &self,
        machine: &str,
        digest: B256,
        create: bool,
    ) -> Option<Value> {
        let state = self.settings().state_dir();
        if let Some(d) = load_disclosure(&state, machine, digest) {
            return d.public();
        }
        if !create {
            return None;
        }
        let settings = self.settings();
        let cfg = settings.machines.get(machine)?;
        let chain_id = crate::chain::chain_id_for(&cfg.chain)?;
        let guardian = crate::settings::guardian_address_for(cfg, &state)?.address;
        let ctx = self.pipeline();
        let operator = ctx.operator?;
        // When the spending plan has a guardian line for this Safe, the line shows its figures, so the
        // plan and the setup review say the same amount; otherwise the same rule, priced now.
        let (cap, fee_budget, gas_ceiling) = match self
            .funding_plan_guardian_figures(&cfg.chain, cfg.safe)
            .and_then(|(cap, fee, ceiling)| Some((cap, fee, u128::try_from(ceiling?).ok()?)))
        {
            Some(figures) => figures,
            None => {
                let (cap, fee, _, ceiling) =
                    writes::guardian_funding::pre_setup_caps(&ctx, &cfg.chain, guardian)
                        .await
                        .ok()??;
                (cap, fee, ceiling)
            }
        };
        let d = SetupDisclosure {
            digest,
            limits: SetupLimits {
                safe: machine.to_string(),
                expected_safe: cfg.safe,
                chain_id,
                guardian,
                operator,
                cap,
                fee_budget,
                gas_ceiling,
                native_symbol: crate::kit_chain::network_by_key(&cfg.chain)?
                    .native_symbol
                    .to_string(),
            },
        };
        let shown = d.public()?;
        std::fs::create_dir_all(disclosure_dir(&state, machine)).ok()?;
        crate::perms::write_private(
            &disclosure_path(&state, machine, digest),
            &serde_json::to_vec(&d).ok()?,
        )
        .ok()?;
        Some(shown)
    }

    /// After the first setup executed, turn protection on under the limits its review showed and
    /// the owner acknowledged. `None` when there is no acknowledgement for the executed batch, or
    /// protection is already on or under way. A fresh plan is enabled only when it stays inside
    /// every disclosed limit (consent source `setup_approval`); otherwise nothing is sent and the
    /// answer carries the plain reason.
    pub(crate) async fn enable_protection_under_setup_consent(
        &self,
        machine: &str,
    ) -> Option<Value> {
        let digest = self.executed_first_setup_digest(machine)?;
        self.enable_under_disclosure(machine, digest).await
    }

    /// [`Self::enable_protection_under_setup_consent`] off the owner page's request: an attempt
    /// that ends without an answer (a read failed) is tried again after each of
    /// [`AFTER_SETUP_RETRY_PAUSES`], while the one-time setup consent is still open. Every attempt
    /// re-checks that consent, whether protection is already on or under way, and the approved
    /// limits, so nothing is sent twice or past what was approved.
    pub(crate) async fn enable_protection_after_setup(&self, machine: &str) -> Option<Value> {
        let answer = retry_while_open(
            &AFTER_SETUP_RETRY_PAUSES,
            || self.enable_protection_under_setup_consent(machine),
            || self.setup_consent_open(machine),
        )
        .await;
        if answer.is_none()
            && let Some(digest) = self.executed_first_setup_digest(machine)
        {
            self.record_setup_attempts_gave_up(machine, digest);
        }
        answer
    }

    /// Records that the automatic attempts under the setup approval for batch `digest` gave up, only
    /// while that approval is acknowledged and unused, so nothing was sent under it. `true` when
    /// recorded.
    fn record_setup_attempts_gave_up(&self, machine: &str, digest: B256) -> bool {
        let state = self.settings().state_dir();
        if setup_consent_used(&state, machine, digest)
            || owner_consent(&state, machine, digest).is_none()
        {
            return false;
        }
        let written = crate::perms::write_private(
            &gave_up_path(&state, machine, digest),
            &serde_json::to_vec(&json!({"at": chrono::Utc::now().timestamp()})).unwrap_or_default(),
        )
        .is_ok();
        if written {
            tracing::warn!(
                machine,
                "protection after setup: gave up; the owner page shows the step"
            );
        }
        written
    }

    /// The executed first setup's one-time consent is acknowledged and not used yet. Local
    /// records only: no network read.
    fn setup_consent_open(&self, machine: &str) -> bool {
        let Some(digest) = self.executed_first_setup_digest(machine) else {
            return false;
        };
        let state = self.settings().state_dir();
        !setup_consent_used(&state, machine, digest)
            && !setup_attempts_gave_up(&state, machine, digest)
            && owner_consent(&state, machine, digest).is_some()
    }

    /// [`Self::enable_protection_under_setup_consent`] for the setup batch `digest`, which the caller confirmed executed.
    async fn enable_under_disclosure(&self, machine: &str, digest: B256) -> Option<Value> {
        let state = self.settings().state_dir();
        // The setup approval turns protection on once, and not after its attempts gave up.
        if setup_consent_used(&state, machine, digest)
            || setup_attempts_gave_up(&state, machine, digest)
        {
            return None;
        }
        // Only what the owner acknowledged on the owner page is consent.
        let limits = owner_consent(&state, machine, digest)?.limits;
        let identity = Identity {
            safe: machine.to_string(),
            expected_safe: limits.expected_safe,
            expected_chain_id: limits.chain_id,
        };
        let ctx = self.pipeline();
        let revision = {
            let _lock = lock(&state).ok()?;
            if let Ok(Some((_, r))) = latest(&ctx, &identity)
                && protection_under_way(r.consent.as_ref().is_some_and(|c| c.approved), &r.status)
            {
                // Protection came on another way; the setup approval is spent, so no later top-up can use it.
                self.spend_setup_consent(machine, digest);
                return None;
            }
            let top_ups = self.waited_top_ups(machine, digest);
            if top_ups == top_up_wait::Waited::Unread {
                // Nothing is known, so nothing is sent, and the approval and the note stay.
                return Some(top_up_answer(
                    writes::earlier_top_up::TOP_UP_UNREAD,
                    self.top_up_wait(machine, digest).is_some(),
                ));
            }
            let review = match self
                .build_review(
                    &ctx,
                    &identity,
                    writes::guardian_funding::Reviewed::of(limits.gas_ceiling, limits.fee_budget),
                )
                .await
            {
                Ok(review) => review,
                Err(e) => {
                    tracing::warn!(
                        machine,
                        "protection after setup: the plan could not be read: {}",
                        crate::redact::scrub(&format!("{e:?}"))
                    );
                    return None;
                }
            };
            if !writes::guardian_funding::same_context(&ctx, &self.pipeline(), &identity) {
                return None;
            }
            let waited = self.top_up_wait(machine, digest).is_some();
            let nothing_to_send = review.amount.is_zero() && review.steps.is_empty();
            if nothing_to_send && !waited {
                // The guardian already has its gas: nothing to send. The setup approval is spent.
                self.spend_setup_consent(machine, digest);
                return None;
            }
            if !nothing_to_send && top_ups == top_up_wait::Waited::Arrived {
                // The approval covered the top-up Orbit waited for. It arrived and isn't enough, so
                // the person is asked.
                self.use_setup_consent(machine, digest).ok()?;
                return Some(top_up_answer(writes::earlier_top_up::TOP_UP_ARRIVED, false));
            }
            // After a wait nobody else starts protection, so this goes on also with nothing to send.
            let covered = if nothing_to_send {
                Ok(())
            } else {
                limits.cover(&review)
            };
            // A later refresh under this approval never sends past the disclosed cap either.
            let mut review = review;
            review.amount_cap = review.amount_cap.map(|c| c.min(limits.cap));
            let (revision, record) = store(&ctx, &identity, review, None).ok()?;
            if let Err(gap) = covered {
                return Some(json!({
                    "turned_on_by": null,
                    "outside_setup_approval": true,
                    "owner_words": outside_words(gap),
                    "next": new_approval_next(Some(gap)),
                    "plan": public(revision, &record, None),
                }));
            }
            revision
        };
        let enabled = self
            .enable_protection_inner(
                EnableArgs {
                    identity: identity.clone(),
                    revision,
                    replaces: None,
                    close_fee_max: None,
                },
                Some(digest),
            )
            .await;
        Some(match enabled {
            // Nothing was signed because of an earlier top-up. Undecided, the setup approval still
            // counts and a later attempt goes on by itself; arrived, the person is asked.
            Ok(plan) if is_top_up_refusal(&plan) => {
                let waits = self.top_up_wait(machine, digest).is_some()
                    && !setup_consent_used(&state, machine, digest);
                json!({
                    "turned_on_by": null,
                    "waits_for_top_up": waits,
                    "code": plan["refusal"]["code"],
                    "owner_words": if waits {
                        json!(top_up_wait::WAITING_WORDS)
                    } else {
                        plan["refusal"]["owner_words"].clone()
                    },
                    "next": "Read get_protection_plan and follow its next.",
                })
            }
            Ok(plan) => json!({
                "turned_on_by": SETUP_APPROVAL,
                "owner_words": "Protection is turning on, as approved with your setup.",
                "plan": with_live_state(&ctx, &identity, plan),
            }),
            Err(why) => json!({
                "turned_on_by": null,
                "reason": why,
                "next": "Read get_protection_plan and follow its next.",
            }),
        })
    }
}
/// The answer when what is known of an earlier top-up already decides that nothing is sent.
fn top_up_answer(words: &str, waits: bool) -> Value {
    json!({
        "turned_on_by": null,
        "waits_for_top_up": waits,
        "code": earlier_top_up_code(words),
        "owner_words": words,
        "next": "Read get_protection_plan and follow its next.",
    })
}
/// Whether this enable was refused because of an earlier top-up.
fn is_top_up_refusal(plan: &Value) -> bool {
    plan["refusal"]["owner_words"]
        .as_str()
        .is_some_and(|words| earlier_top_up_code(words).is_some())
}
/// Protection is already on or on its way: approved, or a send that happened (including one
/// whose answer was lost, `unknown`). The setup approval never sends again then.
fn protection_under_way(approved: bool, status: &str) -> bool {
    approved
        || [
            "running",
            "unknown",
            "funded",
            FUNDED_WATCHDOG_FAILED,
            "confirmed",
        ]
        .contains(&status)
}

/// The pauses before each retry of turning protection on after a setup: bounded, so a busy
/// network isn't hit harder.
pub(crate) const AFTER_SETUP_RETRY_PAUSES: [std::time::Duration; 3] = [
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(15),
    std::time::Duration::from_secs(30),
];

/// Runs `attempt` until it gives an answer, at most once more per pause, and only while
/// `open()` (the consent is still unused). Any answer ends it: a send that went out always
/// answers, so it is never repeated.
async fn retry_while_open<F, Fut, O>(
    pauses: &[std::time::Duration],
    mut attempt: F,
    open: O,
) -> Option<Value>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<Value>>,
    O: Fn() -> bool,
{
    if let Some(answer) = attempt().await {
        return Some(answer);
    }
    for pause in pauses {
        if !open() {
            return None;
        }
        tracing::info!("protection after setup: no answer yet, trying again");
        tokio::time::sleep(*pause).await;
        if let Some(answer) = attempt().await {
            return Some(answer);
        }
    }
    if open() {
        tracing::warn!(
            "protection after setup: not turned on after the retries; the owner page offers it"
        );
    }
    None
}

/// The owner's words when protection can't turn on under the setup approval because the plan
/// moved past what it disclosed.
pub(crate) const FEES_MOVED_WORDS: &str = "Network fees moved since you approved your setup, so \
     protection wasn't turned on yet. Nothing was sent. Check the new amount and turn it on.";
/// The guardian needs more than the approved amount.
pub(crate) const NEEDS_MORE_WORDS: &str = "Your guardian needs more than the amount you \
     approved with your setup, so protection wasn't turned on yet. Nothing was sent. Check the \
     new amount and turn it on.";
/// A wallet in the plan isn't the one shown with the setup.
pub(crate) const WALLET_CHANGED_WORDS: &str = "A wallet in the protection plan changed since \
     you approved your setup, so protection wasn't turned on yet. Nothing was sent. Check the \
     plan and turn it on.";
/// The owner's words for the limit the fresh plan went past.
fn outside_words(gap: ConsentGap) -> &'static str {
    match gap {
        ConsentGap::Fees => FEES_MOVED_WORDS,
        ConsentGap::Amount => NEEDS_MORE_WORDS,
        ConsentGap::Changed => WALLET_CHANGED_WORDS,
    }
}

/// Dedicated cooperative lock, independent of the pipeline nonce lock, retained
/// across the detached orchestration task. CLI and server cannot double-enable.
fn lock(state: &Path) -> Result<crate::file_lock::ExclusiveFileLock> {
    use std::os::unix::fs::OpenOptionsExt;
    let directory = dir(state);
    std::fs::create_dir_all(&directory).map_err(|_| "Protection directory unavailable")?;
    crate::perms::harden_dir(&directory).map_err(|_| "Protection directory unavailable")?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("enable.lock"))
        .map_err(|_| "Protection lock unavailable")?;
    match crate::file_lock::ExclusiveFileLock::try_lock(f) {
        Ok(Some(lock)) => Ok(lock),
        _ => Err(format!("{BUSY}; check its saved status")),
    }
}
/// Where the last enable outcome is kept for a scope, beside its `latest` pointer (a separate
/// file). A fresh review that has not run yet reports it, so a plain read never turns "refused" into "none".
/// The `lastEnable` a plan read reports when the last enable funded the guardian but its watchdog
/// did not start (the owner page shows its card for it, not a wait).
const WATCHDOG_START_FAILED_OUTCOME: &str = "watchdog_start_failed";
fn last_enable_path(ctx: &PipelineCtx, identity: &Identity) -> Result<PathBuf> {
    Ok(key(ctx, identity)?.with_extension("last-enable.json"))
}
fn save_last_enable(ctx: &PipelineCtx, identity: &Identity, last: (B256, &str)) -> Result<()> {
    crate::watchdog_config::save(
        &last_enable_path(ctx, identity)?,
        &serde_json::to_vec(&json!({"revision": last.0, "outcome": last.1}))
            .map_err(|_| "Protection history invalid")?,
    )
}
/// A watchdog that started and reported healthy ends a failed start: the last outcome becomes
/// "confirmed" (same revision), so `watchdog_start_failed` doesn't outlive the failure. Any other
/// outcome is left as it is. Best effort: the plan's live read says the same either way.
pub(crate) fn clear_failed_start(ctx: &PipelineCtx, identity: &Identity) {
    if let Some((revision, outcome)) = load_last_enable(ctx, identity)
        && outcome == WATCHDOG_START_FAILED_OUTCOME
    {
        let _ = save_last_enable(ctx, identity, (revision, "confirmed"));
    }
}
fn load_last_enable(ctx: &PipelineCtx, identity: &Identity) -> Option<(B256, String)> {
    let bytes = crate::watchdog_config::read(&last_enable_path(ctx, identity).ok()?).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let outcome = v["outcome"].as_str()?;
    [
        "confirmed",
        "refused",
        "unknown",
        WATCHDOG_START_FAILED_OUTCOME,
    ]
    .contains(&outcome)
    .then(|| {
        Some((
            serde_json::from_value(v["revision"].clone()).ok()?,
            outcome.to_owned(),
        ))
    })?
}
/// A new plan that pays says that an earlier top-up out of the Safe can still arrive.
fn with_earlier_top_up(ctx: &PipelineCtx, identity: &Identity, mut v: Value) -> Value {
    let (Some(operator), Some(cfg)) = (ctx.operator, ctx.settings.machines.get(&identity.safe))
    else {
        return v;
    };
    if v["available"] != true || v["amountBaseUnits"] == "0" {
        return v;
    }
    let state = ctx.settings.state_dir();
    let payer = writes::earlier_top_up::Payer {
        state: &state,
        machine: &identity.safe,
        safe: identity.expected_safe,
        chain: &cfg.chain,
        operator,
    };
    // One whose number was used by something else is looked at when the new one is sent.
    let may_arrive = writes::earlier_top_up::open(&ctx.indexer, &payer, "")
        .is_ok_and(|all| all.iter().any(|(row, _)| row.status == "never_broadcast"));
    if may_arrive {
        v["earlier_top_up"] =
            json!({"owner_words": TOP_UP_MAY_ALSO_ARRIVE, "next": EARLIER_TOP_UP_NEXT});
    }
    v
}
/// While an enable's transfer is pending: where the network says it stands (`transfer_state`), so
/// "on its way" is only said of a transfer the network has.
async fn with_transfer_state(ctx: &PipelineCtx, identity: &Identity, mut v: Value) -> Value {
    if v["lastEnable"] == "pending"
        && let Ok(Some((_, record))) = latest(ctx, identity)
        && let Source::OperatorNative { plan_id } = &record.review.source
    {
        let state = writes::guardian_funding::shown_transfer_state(ctx, *plan_id).await;
        v["transfer_state"] = json!(state.as_str());
    }
    v
}
/// An open payment that another action went ahead of: it isn't sent any more, so the answer says what
/// it waits for, and names a connection that keeps it from ending. A start made with what the
/// guardian held goes on, so protection isn't called off then.
async fn with_waiting_payment(ctx: &PipelineCtx, identity: &Identity, mut v: Value) -> Value {
    if v["lastEnable"] != "pending" {
        return v;
    }
    let Ok(Some((_, record))) = latest(ctx, identity) else {
        return v;
    };
    let Source::OperatorNative { plan_id } = record.review.source else {
        return v;
    };
    let started = v["payment_open"] == true;
    if !started && writes::guardian_funding::gives_way(ctx, plan_id) {
        v["payment_waits"] = json!(true);
        v["reason"] = json!(PAYMENT_WAITS);
    }
    let silent = writes::guardian_funding::held_up_by(ctx, plan_id).await;
    if !silent.is_empty() {
        let words = connections_silent_words(&silent, started);
        if !started {
            v["payment_waits"] = json!(true);
            v["reason"] = json!(words);
        }
        v["connections_silent"] = json!({"names": silent, "words": words});
        v["next"] = json!(CONNECTIONS_SILENT_NEXT);
    }
    v
}
fn connections_silent_words(silent: &[String], started: bool) -> String {
    let (verb, pronoun, is) = if silent.len() == 1 {
        ("isn't", "it works", "is")
    } else {
        ("aren't", "they work", "are")
    };
    let until = format!("until {pronoun} again or {is} replaced.");
    let names = silent.join(" and ");
    if started {
        format!("{names} {verb} answering Orbit. The earlier payment stays open {until}")
    } else {
        format!(
            "Protection is off. {names} {verb} answering Orbit, and protection can't go on {until}"
        )
    }
}
/// What the answer says is live. `completion_confirmed` is the stored outcome AND the watchdog
/// confirming this Safe now; `watchdog_now` says why not, in the same words as verify_setup.
/// `lastEnable` keeps the last enable outcome.
/// One exception: a plan with nothing to send, while the watchdog confirms this Safe and nobody turned
/// it off. That is confirmed by the live check alone; the plan may have no stored outcome.
fn with_live_state(ctx: &PipelineCtx, identity: &Identity, mut v: Value) -> Value {
    if v["lastEnable"] == "none"
        && let Some((revision, outcome)) = load_last_enable(ctx, identity)
    {
        if outcome == WATCHDOG_START_FAILED_OUTCOME {
            v["watchdog_start_failed"] = json!(true);
        }
        v["lastEnable"] = json!(outcome);
        v["lastEnableRevision"] = json!(revision);
    }
    // An unresolved enable whose transfer was signed and sent is pending on chain, with its
    // hash; without a transfer it stays unknown.
    if v["lastEnable"] == "unknown"
        && let Ok(Some((_, record))) = latest(ctx, identity)
        && ["running", "unknown"].contains(&record.status.as_str())
        && let Source::OperatorNative { plan_id } = &record.review.source
        && let Some(hash) = writes::guardian_funding::sent_hash(ctx, *plan_id)
    {
        v["lastEnable"] = json!("pending");
        v["transactionHash"] = json!(hash);
    }
    let now = crate::watchdog_settings::scope(&ctx.settings, identity)
        .ok()
        .and_then(|scope| {
            let cycle = crate::watchdog_runtime::load(&ctx.settings.state_dir());
            crate::setup::scoped_watchdog_check(
                true,
                Some(&scope),
                cycle.as_ref(),
                &identity.safe,
                chrono::Utc::now().timestamp(),
            )
        });
    let healthy_now = crate::watchdog_settings::overview(&ctx.settings, identity)
        .is_ok_and(|o| o["healthy"] == true);
    if v["completion_confirmed"] == true && !healthy_now {
        v["completion_confirmed"] = json!(false);
        if v["reason"] == PROTECTION_ON {
            v["reason"] = json!(PROTECTION_NOT_CONFIRMED_NOW);
        }
        if v["next"] == PROTECTION_ON_NEXT {
            v["next"] = json!(PROTECTION_NOT_CONFIRMED_NEXT);
        }
    }
    // A failed start is history once the watchdog runs healthy: the flag says what is true now.
    if healthy_now {
        if v["start_checks_ended"] == true {
            v["start_checks_ended"] = json!(false);
            v["reason"] = json!(PROTECTION_ON);
            v["next"] = json!(PROTECTION_ON_NEXT);
        }
        v["watchdog_start_failed"] = json!(false);
        // It runs and there is nothing to send, so there is nothing to turn on or to ask for.
        if v["route"] == "already_funded"
            && v["available"] == true
            && crate::watchdog_autostart::turned_off(&ctx.settings.state_dir()).is_none()
        {
            v["available"] = json!(false);
            v["completion_confirmed"] = json!(true);
            v["reason"] = json!(PROTECTION_ON);
            v["next"] = json!(PROTECTION_ON_NEXT);
        }
    }
    v["watchdog_now"] = match now {
        Some(c) => json!({"status": c.status, "detail": c.detail, "fix": c.fix}),
        None => Value::Null,
    };
    v
}
impl Service {
    pub(crate) async fn protection_plan(&self, identity: Identity) -> Result<Value> {
        let ctx = self.pipeline();
        // Read before the plan, which may already prepare a new one once this payment is settled.
        let close = self.payment_outlook(&ctx, &identity).await;
        let v = self.protection_plan_inner(&ctx, &identity).await?;
        let v = with_live_state(&ctx, &identity, v);
        let mut v = with_transfer_state(&ctx, &identity, v).await;
        // Protection turns on after setup without a second ask when what the owner already approved covers it.
        let by = self.protection_preapproval(&identity, &v);
        v["already_approved_by"] = json!(by);
        if let Some(by) = by {
            v["next"] = json!(preapproved_next(by));
        } else if let Some(next) = ask_first_next(&v) {
            v["next"] = json!(next);
        }
        if !close.is_null() {
            if close["status"] == "not_needed" {
                v["next"] = json!(CLOSE_ASK_NEXT);
            }
            v["close_payment"] = close;
        }
        let v = with_waiting_payment(&ctx, &identity, v).await;
        let mut v = with_earlier_top_up(&ctx, &identity, v);
        // C7P (b): the Safe top-up and its conversion are agent actions under the mandate's hourly
        // limit. When they don't fit this hour, the plan says when they do instead of "now"; the
        // wallet that pays doesn't change, and the policy gate still refuses at send if the count
        // moved meanwhile.
        if v["route"] == "safe_permission" && v["available"] == true {
            let need = if v["conversion"].is_null() { 1 } else { 2 };
            let now = chrono::Utc::now().timestamp();
            if let Ok(Some((at, limit))) =
                crate::pipeline::hourly_room(&ctx, &identity.safe, need, now)
            {
                let watching = self.protection_watching(&identity);
                hold_for_hourly_limit(&mut v, at, limit, need, watching);
            }
        }
        Ok(self.with_top_up_wait(&identity, v))
    }

    /// Whether a live watchdog still watches this Safe (its cycle covers this scope).
    fn protection_watching(&self, identity: &Identity) -> bool {
        let settings = self.settings();
        let Ok(cfg) = self.machine_cfg(&identity.safe) else {
            return false;
        };
        let Some(guardian) = crate::settings::guardian_address_for(&cfg, &settings.state_dir())
        else {
            return false;
        };
        crate::watchdog_runtime::load(&settings.state_dir()).is_some_and(|c| {
            c.watching(&crate::watchdog_runtime::Scope {
                chain_id: identity.expected_chain_id,
                safe: cfg.safe,
                module: cfg.module,
                guardian: guardian.address,
            })
        })
    }

    /// What the owner already approved that covers this protection plan, or `None` (then the owner
    /// is asked). Only once the first setup of this Safe executed, on a host that runs the watchdog,
    /// for a plan ready to enable as shown: `setup_permission` (funded by the guardian top-up
    /// permission in the executed setup, no conversion), `nothing_to_send` (the guardian already has
    /// its gas), or `spending_plan` (the agent's own gas, within the approved spending plan's guardian
    /// line). The operator-recovery route is never covered.
    fn protection_preapproval(&self, identity: &Identity, v: &Value) -> Option<&'static str> {
        let cfg = self.machine_cfg(&identity.safe).ok()?;
        if !cfg!(unix)
            || v["available"] != true
            || v["approved"] == true
            || !self.first_setup_complete(&identity.safe, &cfg)
        {
            return None;
        }
        let raw = |k: &str| v[k].as_str().and_then(|s| s.parse::<U256>().ok());
        // Where the approved spending plan has a line for this guardian, the plan pays it first (enable
        // refuses with protection_waiting_for_gas until it has), so that is what covers it. The same test
        // enable applies (funding_plan_guardian_line_open), so the two can't disagree.
        if v["route"] == "operator_native"
            && self.funding_plan_guardian_line_open(&cfg.chain, identity.expected_safe)
        {
            return Some("spending_plan");
        }
        // The executed setup's acknowledged limits cover this plan.
        if v["route"] == "operator_native"
            && v["conversion"].is_null()
            && let Ok(revision) = serde_json::from_value::<B256>(v["revision"].clone())
            && let Ok(record) = load(&self.settings().state_dir(), revision)
            && self.covered_by_setup(&record.review)
        {
            return Some(SETUP_APPROVAL);
        }
        preapproval(v["route"].as_str()?, !v["conversion"].is_null(), || {
            let (amount, fee) = (raw("amountBaseUnits")?, raw("estimatedFeeBaseUnits")?);
            Some(self.funding_plan_covers_guardian(&cfg.chain, identity.expected_safe, amount, fee))
        })
    }
    async fn protection_plan_inner(&self, ctx: &PipelineCtx, identity: &Identity) -> Result<Value> {
        let (ctx, identity) = (ctx.clone(), identity.clone());
        let guard = lock(&ctx.settings.state_dir());
        if guard.is_err()
            && let Some((revision, record)) = latest(&ctx, &identity)?
            && matches(&ctx, &identity, &record.review)
            && (["running", "unknown"].contains(&record.status.as_str()) || record.start_to_come())
        {
            return Ok(public(revision, &record, None));
        }
        let _lock = guard?;
        let mut old = latest(&ctx, &identity)?;
        if let Some((revision, record)) = &mut old {
            // A guardian may cover several Safes. Resolve its earlier request
            // under that request's own scope before allowing a new scope.
            let was_open = record.status != "funded";
            self.reconcile_protection(&ctx, *revision, record).await?;
            // Orbit's own check makes the start this enable still lacks: the read leaves the record
            // to it, and has it look now when this read is the one that found the payment.
            let now = chrono::Utc::now().timestamp();
            if matches(&ctx, &identity, &record.review)
                && record.status == "funded"
                && self.start_awaited(&ctx, &identity, record, now)
            {
                if was_open && let Some(start) = &mut record.start {
                    start.next_at = now;
                    record.message = Some(START_COMING.into());
                    save(&ctx.settings.state_dir(), *revision, record)?;
                }
                return Ok(public(*revision, record, None));
            }
            if !matches(&ctx, &identity, &record.review) {
                if ["running", "unknown"].contains(&record.status.as_str()) {
                    return Err("Another Safe has an unresolved funding request for this guardian; reconcile it first".into());
                }
                old = None;
            }
        }
        if let Some((_, record)) = &mut old {
            self.settle_missing_start(&identity, record);
        }
        if let Some((_, record)) = &old
            && let Some(open) = back_to_open_payment(&ctx, &identity, record)?
        {
            old = Some(open);
        }
        if let Some((revision, record)) = &old {
            if !matches(&ctx, &identity, &record.review) {
                return Err("A protection plan for this guardian belongs to a different configured scope; inspect its saved operation first".into());
            }
            if record.status == "running" || record.status == "unknown" {
                // Its fees rose past what was approved: a new review in its place is offered in its
                // own field. The plan itself, its revision included, stays the open payment's until
                // that is approved, so a request that only checks again approves nothing.
                if let Some((id_, offer)) = self
                    .offer_in_place(&ctx, &identity, *revision, record)
                    .await
                {
                    let mut value = public(*revision, record, None);
                    value["offer"] = public(id_, &offer, None);
                    value["offer"]["next"] = json!(OFFER_NEXT);
                    value["next"] = json!(OFFER_NEXT);
                    return Ok(value);
                }
                return Ok(public(*revision, record, None));
            }
            let quote_fresh = match &record.review.source {
                Source::SafePermission {
                    conversion: Some(c),
                    ..
                } => ctx.quotes.get_fresh(&c.quote_id, &identity.safe).is_ok(),
                _ => true,
            };
            // A cached plan that sends gas is served only while the guardian still needs it; once the
            // guardian has its gas the plan is built again (nothing to send).
            // A plan that sends nothing (already funded) is never served from the cache: the reserve
            // can rise above the guardian's balance at any time, so it is read again each time.
            if record.status == "prepared"
                && !record.review.amount.is_zero()
                && record.review.gas_bid.is_some()
                && record.review.shortfall.is_zero()
                && chrono::Utc::now().timestamp() <= record.review.expires_at
                && quote_fresh
                && !guardian_funded_now(&ctx, &record.review).await
                && (self.protection_watching(&identity)
                    || can_start_now(&ctx, &record.review).await != Some(true))
            {
                return Ok(public(*revision, record, None));
            }
        }
        // A plan refreshed while an earlier one is still unsent keeps that consent's reviewed gas
        // ceiling, so a small gas rise can stay within what was approved.
        let anchor = old
            .as_ref()
            .and_then(|(_, r)| carried_anchor(&ctx, &identity, r));
        let (review, _) = self.build_under(&ctx, &identity, anchor.as_ref()).await?;
        if !writes::guardian_funding::same_context(&ctx, &self.pipeline(), &identity) {
            return Err("Protection scope changed while preparing the review".into());
        }
        // The dedicated cross-process lock makes creation and latest-pointer update
        // serial with every enable; only this path and enable's refresh create
        // these records.
        let (revision, record) = store(&ctx, &identity, review, anchor)?;
        let carried = consent_revision(&record)? != revision;
        // A review that never ran is not an enable outcome; the last one kept for this scope stands.
        let prior = old
            .as_ref()
            .filter(|(_, r)| !carried && r.status != "prepared")
            .map(|(id, r)| {
                (
                    consent_revision(r).unwrap_or(*id),
                    if r.status == FUNDED_WATCHDOG_FAILED {
                        WATCHDOG_START_FAILED_OUTCOME
                    } else if ["funded", "confirmed"].contains(&r.status.as_str()) {
                        "confirmed"
                    } else {
                        "refused"
                    },
                )
            });
        if let Some(prior) = prior {
            save_last_enable(&ctx, &identity, prior)?;
        }
        Ok(public(revision, &record, prior))
    }
    /// The review that would take the place of `record`'s payment, when only a new approval can still
    /// bring it through. `None` whenever that isn't certain, or another way of funding is due.
    async fn offer_in_place(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        open: B256,
        record: &Record,
    ) -> Option<(B256, Record)> {
        use writes::guardian_funding::Reviewed;
        let Source::OperatorNative { plan_id } = &record.review.source else {
            return None;
        };
        if record.status != "unknown"
            || !writes::guardian_funding::needs_new_approval(ctx, *plan_id)
                .await
                .unwrap_or(false)
        {
            return None;
        }
        if let Some((id_, offer)) = offered(ctx, identity, open)
            && chrono::Utc::now().timestamp() <= offer.review.expires_at
        {
            return Some((id_, offer));
        }
        let mut review = self
            .build_review(ctx, identity, Reviewed::in_place_of(*plan_id))
            .await
            .ok()?;
        if !matches!(review.source, Source::OperatorNative { .. })
            || !writes::guardian_funding::same_context(ctx, &self.pipeline(), identity)
        {
            return None;
        }
        review.replaces = Some(Replaced {
            record: open,
            revision: consent_revision(record).ok()?,
            plan_id: *plan_id,
            amount: record.review.amount,
        });
        let id_ = id(&review).ok()?;
        let offer = Record {
            review,
            status: "prepared".into(),
            message: None,
            completed_steps: 0,
            next: None,
            consent: None,
            start: None,
        };
        save(&ctx.settings.state_dir(), id_, &offer).ok()?;
        point(&offer_path(ctx, identity).ok()?, id_).ok()?;
        Some((id_, offer))
    }
    pub(crate) async fn enable_protection(&self, args: EnableArgs) -> Result<Value> {
        let ctx = self.pipeline();
        let identity = args.identity.clone();
        // An enable the owner's setup approval covers records that as its source.
        let setup = load(&ctx.settings.state_dir(), args.revision)
            .ok()
            .filter(|r| self.covered_by_setup(&r.review))
            .and_then(|_| self.executed_first_setup_digest(&args.identity.safe));
        let v = self.enable_protection_inner(args, setup).await?;
        // Protection turned on (or is turning on) another way after the setup ran: the setup approval is spent.
        let on = [
            "running",
            "unknown",
            "funded",
            FUNDED_WATCHDOG_FAILED,
            WATCHDOG_START_FAILED_OUTCOME,
            "confirmed",
        ]
        .iter()
        .any(|s| v["lastEnable"] == *s || v["status"] == *s)
            || v["approved"] == true
            || v["completion_confirmed"] == true;
        if on && let Some(digest) = self.executed_first_setup_digest(&identity.safe) {
            self.spend_setup_consent(&identity.safe, digest);
        }
        let v = with_live_state(&ctx, &identity, v);
        let v = with_transfer_state(&ctx, &identity, v).await;
        Ok(with_waiting_payment(&ctx, &identity, v).await)
    }
    /// `setup`: the executed setup batch whose owner-acknowledged approval
    /// covers this enable (consent source `setup_approval`, used once).
    async fn enable_protection_inner(
        &self,
        args: EnableArgs,
        setup: Option<B256>,
    ) -> Result<Value> {
        let approved_by = setup.map(|_| SETUP_APPROVAL);
        let ctx = self.pipeline();
        let state = ctx.settings.state_dir();
        let guard = lock(&state)?;
        // An expired plan that never ran may have been removed; it was replaced by a newer one.
        if !path(&state, args.revision).exists() {
            return Err(SUPERSEDED.into());
        }
        let named = load(&state, args.revision)?;
        if !matches(&ctx, &args.identity, &named.review) {
            return Err(scope_changed(&ctx, &args.identity, &named.review));
        }
        // A plan in place of an open payment is approved only by a request that names that payment
        // too: one that doesn't know the new amount can't, whatever revision it sends.
        let names_it = match &named.review.replaces {
            Some(open) if !named.consent.as_ref().is_some_and(|c| c.approved) => {
                args.replaces == Some(open.revision)
            }
            Some(open) => args.replaces.is_none_or(|r| r == open.revision),
            None => args.replaces.is_none(),
        };
        if !names_it {
            return Err(OFFER_NOT_NAMED.into());
        }
        // Whether something approved earlier covers it, so that this plan's own text wasn't asked
        // about; whatever its quote's age is now.
        let asked_before = approved_by.or_else(|| {
            let mut shown = public(args.revision, &named, None);
            shown["available"] = json!(true);
            shown["approved"] = json!(false);
            self.protection_preapproval(&args.identity, &shown)
        });
        // The approved revision names a consent. The current record may be a refresh of it within its
        // disclosed caps, which that approval still covers. Or it is the review offered in place of
        // the current record's open payment.
        let mut in_place = None;
        let (mut current, mut record) = match latest(&ctx, &args.identity)? {
            Some((open, r)) if named.review.replaces.is_some() && open != args.revision => {
                in_place =
                    offered(&ctx, &args.identity, open).filter(|(id_, _)| *id_ == args.revision);
                if in_place.is_none() {
                    return Err(SUPERSEDED.into());
                }
                (open, r)
            }
            Some((id_, r)) if id_ == args.revision || consent_revision(&r)? == args.revision => {
                (id_, r)
            }
            _ => return Err(SUPERSEDED.into()),
        };
        if !matches(&ctx, &args.identity, &record.review) {
            return Err(scope_changed(&ctx, &args.identity, &record.review));
        }
        self.reconcile_protection(&ctx, current, &mut record)
            .await?;
        if let Some((id_, offer)) = in_place {
            // The earlier payment landed after all, or ended another way: nothing takes its place.
            if record.status != "unknown" {
                self.confirm_funded_protection(&ctx, current, &mut record)
                    .await?;
                return Ok(public(current, &record, None));
            }
            (current, record) = (id_, offer);
        }
        let in_place = record.status == "prepared" && record.review.replaces.is_some();
        // A transfer still unmined that today's fees have priced out is signed again at its own
        // nonce, within the reviewed ceiling the approval covers, then reconciled. One the network
        // provably doesn't have (its send was refused) goes out again: the same signed bytes, or
        // signed again when those are priced out. Any other is left alone; nothing is ever sent at
        // another nonce.
        let mut close = Value::Null;
        let mut resend = true;
        if record.status == "unknown"
            && let Source::OperatorNative { plan_id } = record.review.source
        {
            // What the guardian holds may be enough to start, whatever becomes of the payment.
            self.start_with_payment_open(&ctx, current, &mut record)
                .await;
            // And with its whole reserve there, the payment isn't needed any more.
            if args.close_fee_max.is_some()
                || writes::guardian_funding::is_closing(&ctx, plan_id)
                || guardian_funded_now(&ctx, &record.review).await
            {
                (close, resend) = self
                    .close_unneeded(&ctx, plan_id, &record, args.close_fee_max)
                    .await;
                self.reconcile_protection(&ctx, current, &mut record)
                    .await?;
            }
        }
        if resend
            && record.status == "unknown"
            && let Source::OperatorNative { plan_id } = &record.review.source
            && (writes::guardian_funding::priced_out(&ctx, *plan_id)
                .await
                .unwrap_or(false)
                || writes::guardian_funding::transfer_state(&ctx, *plan_id).await
                    == writes::guardian_funding::TransferState::NotOnNetwork)
        {
            let plan_id = *plan_id;
            // Its outcome is read back by the reconcile below.
            let _ = writes::guardian_funding::execute_again(
                ctx.clone(),
                plan_id,
                &args.identity,
                || writes::guardian_funding::same_context(&ctx, &self.pipeline(), &args.identity),
            )
            .await;
            self.reconcile_protection(&ctx, current, &mut record)
                .await?;
        }
        // Asked for again, so Orbit's own rounds look for this payment again too, whether it had to
        // be sent again or is still waiting on the network.
        if resend
            && record.status == "unknown"
            && let Some(start) = record.start.as_mut().filter(|s| !s.made)
        {
            *start = Start {
                failed: start.failed.take(),
                ..Start::approved(chrono::Utc::now().timestamp())
            };
            save(&state, current, &record)?;
        }
        // A funded review whose first watchdog check had not finished is confirmed by the original
        // consent once a fresh matching cycle is observed. Read-only: nothing is signed or sent again.
        self.confirm_funded_protection(&ctx, current, &mut record)
            .await?;
        if record.status != "prepared" {
            let mut answer = public(current, &record, None);
            if !close.is_null() {
                if close["status"] == "not_needed" {
                    answer["next"] = json!(CLOSE_ASK_NEXT);
                }
                answer["close_payment"] = close;
            }
            return Ok(answer);
        }
        // A yes to closing a payment never sends one.
        if args.close_fee_max.is_some() {
            let mut answer = public(current, &record, None);
            answer["close_payment"] =
                json!({"status": "not_closed", "words": NOTHING_TO_CLOSE_WORDS});
            return Ok(answer);
        }
        // Protection that isn't on yet starts with what the guardian holds, when that is enough at
        // today's price: nothing is sent, so neither the spending plan nor a new quote matters. A
        // plan that sends nothing is started only on that reading.
        let sends = !record.review.amount.is_zero();
        let starts_as_it_is = if in_place || self.protection_watching(&args.identity) {
            false
        } else {
            match can_start_now(&ctx, &record.review).await {
                Some(enough) => enough,
                None if sends => false,
                None => return Err(GUARDIAN_GAS_UNREAD.into()),
            }
        };
        // The guardian's gas from the agent's own wallet is the approved spending plan's to pay while
        // its guardian line is open; enable never pays it outside the plan's accounting.
        if !starts_as_it_is
            && matches!(record.review.source, Source::OperatorNative { .. })
            && self
                .funding_plan_guardian_line_open(&record.review.chain, args.identity.expected_safe)
        {
            return Err(PLAN_PAYS_GUARDIAN.into());
        }
        // Gas moved since the review, or its quote expired. Refresh it under the same consent; within
        // the disclosed caps the approval still covers it, and outside them it is a new review that
        // needs a new approval, with nothing sent.
        if !starts_as_it_is
            && let Some((next_id, mut next)) = self
                .refresh_within_consent(&ctx, &args.identity, &record)
                .await?
        {
            if consent_revision(&next)? != args.revision {
                if next.next.is_none() {
                    next.next = Some(new_approval_next(None));
                }
                save(&state, next_id, &next)?;
                return Ok(public(next_id, &next, None));
            }
            (current, record) = (next_id, next);
        }
        // Read the guardian's balance at send time. If it already has its gas, nothing is sent: the
        // plan is built again (nothing to send) under the same consent and protection turns on with no transfer.
        let mut nothing_to_send = false;
        let no_longer_enough =
            !sends && !starts_as_it_is && !self.protection_watching(&args.identity);
        if !in_place
            && ((sends && starts_as_it_is)
                || no_longer_enough
                || guardian_funded_now(&ctx, &record.review).await)
        {
            let anchor = carried_anchor(&ctx, &args.identity, &record);
            let (review, _) = self
                .build_under(&ctx, &args.identity, anchor.as_ref())
                .await?;
            let (next_id, mut next) = store(&ctx, &args.identity, review, anchor)?;
            if !(next.review.amount.is_zero() && next.review.steps.is_empty())
                || consent_revision(&next)? != args.revision
            {
                if next.next.is_none() {
                    next.next = Some(new_approval_next(None));
                }
                save(&state, next_id, &next)?;
                return Ok(public(next_id, &next, None));
            }
            (current, record) = (next_id, next);
            nothing_to_send = true;
        }
        if chrono::Utc::now().timestamp() > record.review.expires_at {
            return Err(QUOTE_EXPIRED.into());
        }
        if !record.review.shortfall.is_zero() {
            return Err(AGENT_NEEDS_GAS.into());
        }
        // The setup approval covers this one enable; record its use before anything is sent.
        let used = match setup {
            Some(digest) => Some((digest, self.use_setup_consent(&args.identity.safe, digest)?)),
            None => None,
        };
        let not_approved = record.consent.clone();
        // Named before the send: one that arrives during it is still known afterwards.
        let open_top_ups = top_up_wait::open_top_ups(&ctx, &args.identity);
        // The explicit enable of this revision is the owner's approval.
        let original = record
            .consent
            .as_ref()
            .map_or_else(|| record.review.clone(), |c| c.original.clone());
        let text = ApprovedText::of(asked_before, &original);
        record.consent = Some(Consent {
            original,
            approved: true,
            approved_by: approved_by.map(str::to_string),
            text: Some(text),
        });
        record.start = Some(Start::approved(chrono::Utc::now().timestamp()));
        record.status = "running".into();
        save(&state, current, &record)?;
        if in_place {
            // Approved: from here on this review is the scope's current one.
            point(&key(&ctx, &args.identity)?, current)?;
        }
        let service = self.clone();
        let identity = args.identity.clone();
        let task = tokio::spawn(async move {
            let _guard = guard;
            let mut result = service.run_protection(&ctx, current, &mut record).await;
            // The guardian's need fell between the refresh above and the send: the send refuses
            // before signing anything, so nothing was sent. The approval covers up to what it
            // reviewed, so the smaller transfer is refreshed under it and sent in this same press;
            // once only, and never when the refresh needs a new approval.
            if result
                .as_ref()
                .is_err_and(|m| m == writes::guardian_funding::NEEDS_LESS)
                && let Ok(Some((next_id, mut next))) = service
                    .resend_smaller(&ctx, &identity, current, &record)
                    .await
            {
                result = service.run_protection(&ctx, next_id, &mut next).await;
                (current, record) = (next_id, next);
            }
            // An earlier top-up arrived after the balance was read, so nothing was signed. When that
            // is enough, protection starts with it under this same approval; otherwise the refusal
            // stands and the person is asked.
            if !in_place
                && result
                    .as_ref()
                    .is_err_and(|m| m == writes::earlier_top_up::TOP_UP_ARRIVED)
                && let Ok(Some((next_id, mut next))) =
                    service.start_as_funded(&ctx, &identity, &record).await
            {
                result = service.run_protection(&ctx, next_id, &mut next).await;
                (current, record) = (next_id, next);
                nothing_to_send = true;
            }
            if let Err(message) = result {
                record.message = Some(message);
                if service
                    .reconcile_protection(&ctx, current, &mut record)
                    .await
                    .is_err()
                {
                    record.status = "unknown".into();
                } else if record.start_to_come()
                    && record.next.as_deref() != Some(TURNED_OFF_NEXT)
                    // The payment is there after all, so this request goes on to the start.
                    && let Err(message) = service
                        .confirm_funded_protection(&ctx, current, &mut record)
                        .await
                {
                    record.message = Some(message);
                }
                // Only an earlier top-up stood in the way and nothing was signed: the setup approval
                // wasn't used, and this plan stands unapproved again.
                if let Some((digest, written)) = &used
                    && let Some(top_ups) = open_top_ups
                    && record.status == "refused"
                    && record.message.as_deref().is_some_and(top_up_undecided)
                    && nothing_signed(&ctx, &record.review)
                    && service.take_back_setup_consent(&identity.safe, *digest, written)
                {
                    record.consent = not_approved;
                    record.start = None;
                    record.next = Some(top_up_wait::WAITING_NEXT.into());
                    service.wait_for_top_up(&identity.safe, *digest, top_ups);
                }
            }
            if save(&ctx.settings.state_dir(), current, &record).is_err() {
                return Err("Protection outcome persistence is unverified; inspect the exact saved operation".into());
            }
            if in_place {
                // Refused before anything was signed: the earlier payment stays the current one.
                let _ = back_to_open_payment(&ctx, &identity, &record);
            }
            let mut answer = public(current, &record, None);
            if nothing_to_send {
                answer["nothing_to_send"] = json!(true);
            }
            Ok(answer)
        });
        task.await
            .map_err(|_| "Protection request is unverified; inspect its saved status".to_string())?
    }
    /// When a prepared agent-wallet transfer no longer fits what it was reviewed for (gas moved, or
    /// its quote expired), build the fresh review under the same consent and gas ceiling. `None`
    /// when the review still fits, or its source is not refreshed here. Caller holds enable.lock.
    async fn refresh_within_consent(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        record: &Record,
    ) -> Result<Option<(B256, Record)>> {
        let Source::OperatorNative { plan_id } = &record.review.source else {
            return Ok(None);
        };
        if record.review.replaces.is_some() {
            // What was shown is approved as it is, or shown again; never refreshed on the way.
            return Ok(None);
        }
        let plan = writes::guardian_funding::reviewed_plan(ctx, *plan_id, identity)?;
        if plan.gas_bid.is_none() {
            // A plan from before gas bids is refused by its own send path.
            return Ok(None);
        }
        if chrono::Utc::now().timestamp() <= record.review.expires_at {
            let fresh = writes::guardian_funding::inspect_within(
                ctx,
                identity,
                writes::guardian_funding::Reviewed::of(plan.gas_price, plan.fee_budget_raw)
                    .judged_at(plan.gas_bid),
            )
            .await?;
            // A review the agent wallet can no longer pay, while the fresh one needs less, is refreshed
            // under the same approval; so is one whose cap fell (gas fell past half its bid): it sends no
            // more than the lower cap.
            let cap_fell = matches!(
                (fresh.amount_cap_raw, plan.amount_cap_raw),
                (Some(now), Some(then)) if now < then
            );
            if !plan.needs_more_than(&fresh) && !plan.falls_back_under(&fresh) && !cap_fell {
                return Ok(None);
            }
        }
        let anchor = carried_anchor(ctx, identity, record);
        let (review, gap) = self.build_under(ctx, identity, anchor.as_ref()).await?;
        if !writes::guardian_funding::same_context(ctx, &self.pipeline(), identity) {
            return Err("Protection scope changed while refreshing the review".into());
        }
        let (id_, mut next) = store(ctx, identity, review, anchor)?;
        if next.consent.is_none() {
            next.next = Some(new_approval_next(gap));
        }
        Ok(Some((id_, next)))
    }
    /// After the send refused because the guardian now needs less than reviewed (nothing signed),
    /// the fresh, smaller review under the same approval, marked running and saved; `None` when
    /// the refresh needs its own approval or doesn't change the plan. Caller holds enable.lock.
    async fn resend_smaller(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        current: B256,
        record: &Record,
    ) -> Result<Option<(B256, Record)>> {
        let approved = record.consent.clone();
        let revision = consent_revision(record)?;
        // Nothing was sent, so the review is the prepared one again and its consent carries. Only
        // this in-memory copy says so: the saved record keeps its status, so no reader sees a
        // prepared plan meanwhile, and enable.lock (held by the caller across processes) keeps a
        // second enable out until this press ends (Security N1 on 49e3ba7).
        let mut prepared = record.clone();
        prepared.status = "prepared".into();
        let refreshed = self.refresh_within_consent(ctx, identity, &prepared).await;
        let usable = match refreshed {
            Ok(Some((next_id, next)))
                if next_id != current
                    && next.consent.is_some()
                    && consent_revision(&next).is_ok_and(|r| r == revision)
                    && next.review.shortfall.is_zero() =>
            {
                Some((next_id, next))
            }
            _ => None,
        };
        let Some((next_id, mut next)) = usable else {
            // The refusal stands as it was.
            return Ok(None);
        };
        next.consent = approved;
        next.start = Some(Start::approved(chrono::Utc::now().timestamp()));
        next.status = "running".into();
        save(&ctx.settings.state_dir(), next_id, &next)?;
        Ok(Some((next_id, next)))
    }
    /// After the send refused because an earlier top-up arrived (nothing signed): the review that
    /// sends nothing, under the same approval, marked running and saved. `None` when the guardian
    /// still needs money. Caller holds enable.lock.
    async fn start_as_funded(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        record: &Record,
    ) -> Result<Option<(B256, Record)>> {
        let mut prepared = record.clone();
        prepared.status = "prepared".into();
        let anchor = carried_anchor(ctx, identity, &prepared);
        let (review, _) = self.build_under(ctx, identity, anchor.as_ref()).await?;
        if !(review.amount.is_zero() && review.steps.is_empty())
            || !writes::guardian_funding::same_context(ctx, &self.pipeline(), identity)
        {
            return Ok(None);
        }
        let (next_id, mut next) = store(ctx, identity, review, anchor)?;
        if next.consent.is_none() || consent_revision(&next)? != consent_revision(record)? {
            return Ok(None);
        }
        next.consent = record.consent.clone();
        next.start = Some(Start::approved(chrono::Utc::now().timestamp()));
        next.status = "running".into();
        save(&ctx.settings.state_dir(), next_id, &next)?;
        Ok(Some((next_id, next)))
    }
    /// Builds a fresh review that may stay under `anchor`'s consent. Only an agent-wallet consent
    /// can carry to a sending refresh, so only its reviewed gas ceiling and fee budget are kept, and
    /// only while the refresh stays within them. Any review that needs its own approval is rebuilt
    /// with its usual ceiling. The second value says which limit the refresh under the kept ceiling
    /// went past, when it did.
    async fn build_under(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        anchor: Option<&Consent>,
    ) -> Result<(Review, Option<ConsentGap>)> {
        use writes::guardian_funding::Reviewed;
        let Some(original) = anchor
            .map(|c| &c.original)
            .filter(|o| matches!(o.source, Source::OperatorNative { .. }))
        else {
            let review = self
                .build_review(ctx, identity, Reviewed::default())
                .await?;
            return Ok((review, None));
        };
        let mut review = self
            .build_review(
                ctx,
                identity,
                Reviewed::of(original.gas_price, original.fee).judged_at(original.gas_bid),
            )
            .await?;
        let Some(gap) = consent_gap(original, &review) else {
            // The cap this refresh uses, never above the approved one.
            review.amount_cap = effective_cap(Some(original), review.amount_cap);
            return Ok((review, None));
        };
        let review = self
            .build_review(ctx, identity, Reviewed::default())
            .await?;
        Ok((review, Some(gap)))
    }
    /// Observe and build a fresh review for this exact scope. Writes no protection record; a native
    /// plan's own quote is saved. `reviewed`: an earlier consent's reviewed gas ceiling and fee
    /// budget to keep.
    async fn build_review(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        reviewed: writes::guardian_funding::Reviewed,
    ) -> Result<Review> {
        let observed = writes::guardian_funding::inspect_within(ctx, identity, reviewed).await?;
        let provider = ctx
            .providers
            .get(&observed.chain)
            .map_err(|_| "Protection RPC unavailable")?;
        let now = chrono::Utc::now().timestamp();
        let mut review = Review {
            identity: identity.clone(),
            module: observed.module,
            chain: observed.chain.clone(),
            operator: observed.operator,
            guardian: observed.guardian,
            native_symbol: observed.native_symbol.clone(),
            source: Source::AlreadyFunded,
            amount: U256::ZERO,
            operator_balance: observed.operator_balance_raw,
            reserve: observed.operator_reserve_raw,
            shortfall: U256::ZERO,
            fee: U256::ZERO,
            gas_price: observed.gas_price,
            gas_bid: observed.gas_bid,
            steps: vec![],
            issued_at: now,
            expires_at: now + 300,
            reason: "Guardian gas is sufficient. Enable monitoring for this exact Safe.".into(),
            amount_cap: None,
            steps_expire_at: None,
            replaces: None,
            guardian_balance: None,
            closable: false,
        };
        // Protection that isn't on yet starts with what the guardian holds, when that is enough at
        // the price just read; a top-up up to the full reserve stays advised, and possible.
        let starts_as_it_is = !observed.amount_raw.is_zero()
            && !self.protection_watching(identity)
            && crate::setup::protection_can_start(
                observed.guardian_balance_raw,
                observed.price_now,
            );
        if starts_as_it_is {
            review.reason = "Guardian gas is enough to start. Enable monitoring for this exact Safe. Its gas is below the usual reserve, so a small top-up is advised.".into();
        }
        if !observed.amount_raw.is_zero() && !starts_as_it_is {
            let root = crate::instructions::verify::fetch_onchain_root(provider, observed.module)
                .await
                .map_err(|_| "Active permission root unavailable")?;
            let health = self
                .gas_health(&identity.safe, Some(&format!("{root:?}")))
                .await;
            let permission = &health["active_top_up_permission"];
            // A zero root (a configuration-only network, such as an added one with no positions) permits
            // nothing, so no Safe top-up exists and the agent-wallet transfer below is the only route.
            if !root.is_zero() && permission["status"] == "unknown" {
                return Err("Active Safe funding permissions are unverified; refresh them before choosing a funding source".into());
            }
            let candidates = permission["permissions"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|p| {
                            p["recipient"]
                                .as_str()
                                .and_then(|s| s.parse::<Address>().ok())
                                == Some(observed.guardian)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if candidates.len() > 1 {
                return Err(
                    "Multiple guardian top-ups are active; review one unambiguous permission"
                        .into(),
                );
            }
            let mut safe_source = None;
            if let Some(p) = candidates.first() {
                let amount = p["amount_base_units"]
                    .as_str()
                    .and_then(|v| v.parse::<U256>().ok())
                    .ok_or("Fixed top-up amount unavailable")?;
                let wrapped = p["wrapped_token"]
                    .as_str()
                    .and_then(|v| v.parse::<Address>().ok())
                    .ok_or("Fixed top-up asset unavailable")?;
                let action = p["action"]
                    .as_str()
                    .ok_or("Fixed top-up action unavailable")?
                    .to_string();
                let affordability = health["refill_affordability"]
                    .as_array()
                    .and_then(|a| a.iter().find(|p| p["action"] == action))
                    .ok_or("Safe funding balance unavailable")?;
                let missing = affordability["shortfall_base_units"]
                    .as_str()
                    .and_then(|v| v.parse::<U256>().ok())
                    .ok_or("Safe funding balance unavailable")?;
                // The fixed top-up is used whenever it brings the guardian to its reserve at today's price;
                // the agent wallet's headroom target is not a reason to pass it over.
                let reserve_shortfall = observed
                    .guardian_reserve_raw
                    .saturating_sub(observed.guardian_balance_raw);
                // A top-up the Safe would refuse right now (its wait between two top-ups) is
                // not a source; the other ways of funding the guardian are offered instead.
                if amount >= reserve_shortfall && affordability["possible_now"] != false {
                    let conversion = if missing.is_zero() {
                        None
                    } else {
                        writes::guardian_conversion::prepare(ctx, &identity.safe, wrapped, missing)
                            .await?
                    };
                    if missing.is_zero() || conversion.is_some() {
                        safe_source = Some(Source::SafePermission {
                            root,
                            action,
                            wrapped,
                            amount,
                            conversion,
                        });
                    }
                }
            }
            if let Some(source) = safe_source {
                review.source = source;
                review.guardian_balance = Some(observed.guardian_balance_raw);
                review.reason="Use the active owner-approved Safe top-up, acquiring only its wrapped-native shortfall when needed.".into();
                if let Source::SafePermission {
                    action,
                    amount,
                    conversion,
                    ..
                } = &review.source
                {
                    review.amount = *amount;
                    let mut calls = vec![];
                    if let Some(c) = conversion {
                        review.steps_expire_at = Some(review.expires_at);
                        review.expires_at = review.expires_at.min(c.expires_at);
                        calls.push(c.call.clone());
                    }
                    calls.push(CallSpec::Harvest {
                        action: action.clone(),
                        params: Default::default(),
                        swap_orders: vec![],
                    });
                    for call in calls {
                        let resolved = pipeline::resolve_call(
                            ctx,
                            &identity.safe,
                            ctx.cfg(&identity.safe).map_err(|_| "Safe unavailable")?,
                            &call,
                        )
                        .await
                        .map_err(|_| "Funding call could not be resolved")?;
                        let built = writes::build::build_call(
                            ctx.cfg(&identity.safe).map_err(|_| "Safe unavailable")?,
                            ctx.lib(&identity.safe)
                                .map_err(|_| "Active library unavailable")?,
                            &resolved.call,
                        )
                        .map_err(|_| "Funding call could not be built")?;
                        let fee = writes::protection_budget::quote_budget(
                            provider,
                            identity.expected_chain_id,
                            crate::setup::ACTION_GAS_UNITS as u64,
                            built.data.len(),
                            review.gas_price,
                        )
                        .await?;
                        review.fee = review
                            .fee
                            .checked_add(fee)
                            .ok_or("Funding fee budget is out of range")?;
                        review.steps.push(Step {
                            call,
                            to: built.to,
                            value: built.value,
                            data_hash: alloy::primitives::keccak256(&built.data),
                            data_bytes: built.data.len() as u64,
                            fee,
                        });
                    }
                }
                review.shortfall = review
                    .fee
                    .checked_add(review.reserve)
                    .ok_or("Funding fee budget is out of range")?
                    .saturating_sub(review.operator_balance);
            } else {
                let native =
                    writes::guardian_funding::prepare_within(ctx, identity, reviewed).await?;
                let plan_id: B256 = serde_json::from_value(native["plan_id"].clone())
                    .map_err(|_| "Native funding quote unavailable")?;
                let plan = writes::guardian_funding::reviewed_plan(ctx, plan_id, identity)?;
                review.source = Source::OperatorNative { plan_id };
                review.closable = true;
                review.amount = plan.amount_raw;
                review.fee = plan.fee_budget_raw;
                review.shortfall = plan.operator_shortfall_raw;
                review.expires_at = plan.expires_at;
                review.amount_cap = plan.amount_cap_raw;
                review.reason="No usable supported Safe funding path is available. Review this bounded transfer from the agent wallet, keeping its action reserve. If gas rises before it is sent, the same approval covers sending up to the approved funding cap, and no more.".into();
            }
        }
        Ok(review)
    }
    /// Caller holds enable.lock. Recovery never signs, sends or approves.
    async fn reconcile_protection(
        &self,
        ctx: &PipelineCtx,
        revision: B256,
        record: &mut Record,
    ) -> Result<()> {
        if !["running", "unknown"].contains(&record.status.as_str()) {
            return Ok(());
        }
        let r = &record.review;
        if !matches(ctx, &r.identity, r)
            || !writes::guardian_funding::same_context(ctx, &self.pipeline(), &r.identity)
        {
            return Err("Protection scope changed during recovery".into());
        }
        match &r.source {
            Source::OperatorNative { plan_id } => {
                let observed = writes::guardian_funding::status(ctx, *plan_id, &r.identity).await?;
                let status = observed["status"].as_str();
                if status == Some("transfer_confirmed") {
                    // Best effort: an earlier plan's row can stay open if this fails, because nothing reads
                    // this payment again. Protection doesn't wait for it.
                    let _ = writes::guardian_funding::settle_replaced(ctx, *plan_id).await;
                    if writes::guardian_funding::is_closing(ctx, *plan_id) {
                        record_protection_event(ctx, r, "ProtectionPaymentArrived", *plan_id);
                    }
                }
                if status == Some(writes::guardian_funding::PAYMENT_GIVEN_WAY)
                    && let Err(why) = writes::guardian_funding::settle_replaced(ctx, *plan_id).await
                {
                    // Nothing reads this payment again once the enable has ended, so it stays open
                    // until the payment's row is closed too.
                    tracing::warn!(%why, "a payment that can't arrive any more is still open");
                    record.status = "unknown".into();
                    return Ok(());
                }
                if status == Some(writes::guardian_funding::PAYMENT_CLOSED) {
                    let _ = writes::guardian_funding::settle_replaced(ctx, *plan_id).await;
                    record_protection_event(ctx, r, "ProtectionPaymentClosed", *plan_id);
                }
                record.status = match status {
                    // Closed: nothing is open any more. Whether the guardian holds enough is read
                    // before anything is started or confirmed.
                    Some(
                        "transfer_confirmed"
                        | "already_funded"
                        | writes::guardian_funding::PAYMENT_CLOSED,
                    ) => "funded",
                    // Started with what the guardian held: that goes on, and its gas is read again.
                    Some(writes::guardian_funding::PAYMENT_GIVEN_WAY)
                        if record.start.as_ref().is_some_and(|s| s.made) =>
                    {
                        "funded"
                    }
                    Some(
                        writes::guardian_funding::PAYMENT_GIVEN_WAY
                        | "quote_expired"
                        | "review_required"
                        | "operator_top_up_required"
                        | "transfer_reverted",
                    ) => "refused",
                    _ => "unknown",
                }
                .into();
                // A refusal always says why: the run's own reason, else what the transfer shows.
                if record.status == "refused" && record.message.is_none() {
                    record.message = match status {
                        Some(writes::guardian_funding::PAYMENT_GIVEN_WAY) => {
                            Some(PAYMENT_GAVE_WAY.into())
                        }
                        Some("quote_expired") => Some(QUOTE_EXPIRED.into()),
                        Some("operator_top_up_required") => Some(AGENT_NEEDS_GAS.into()),
                        Some("transfer_reverted") => {
                            Some(writes::guardian_funding::REVERTED.into())
                        }
                        _ => None,
                    };
                }
            }
            Source::AlreadyFunded => {
                record.status = "funded".into();
            }
            Source::SafePermission { .. } => {
                for (index, step) in r.steps.iter().enumerate().skip(record.completed_steps) {
                    let operation = format!("watchdog-protection:{revision}:{index}");
                    let (row, pending) = {
                        let store = ctx
                            .indexer
                            .lock()
                            .map_err(|_| "Protection activity unavailable")?;
                        (
                            store
                                .get_operation(&operation)
                                .map_err(|_| "Protection operation unavailable")?,
                            store
                                .get_pending(&operation)
                                .map_err(|_| "Protection policy review unavailable")?,
                        )
                    };
                    if row.as_ref().is_some_and(|o| o.machine != r.identity.safe)
                        || pending
                            .as_ref()
                            .is_some_and(|p| p.machine != r.identity.safe)
                    {
                        return Err("Protection operation scope changed".into());
                    }
                    if let Some(hash) = row.as_ref().and_then(|o| o.tx_hash.as_deref()) {
                        let hash: B256 = hash
                            .parse()
                            .map_err(|_| "Protection transaction hash invalid")?;
                        let provider = ctx
                            .providers
                            .get(&r.chain)
                            .map_err(|_| "Protection RPC unavailable")?;
                        if provider
                            .get_chain_id()
                            .await
                            .map_err(|_| "Protection chain unavailable")?
                            != r.identity.expected_chain_id
                        {
                            return Err("Protection chain mismatch".into());
                        }
                        let receipt = provider
                            .get_transaction_receipt(hash)
                            .await
                            .map_err(|_| "Protection receipt unavailable")?;
                        if let Some(receipt) = receipt {
                            let tx = provider
                                .get_transaction_by_hash(hash)
                                .await
                                .map_err(|_| "Protection transaction unavailable")?
                                .ok_or("Protection transaction unavailable")?;
                            if receipt.transaction_hash != hash
                                || receipt.block_hash.is_none()
                                || receipt.block_number.is_none()
                                || tx.tx_hash() != hash
                                || tx.from() != r.operator
                                || tx.to() != Some(step.to)
                                || tx.value() != step.value
                                || alloy::primitives::keccak256(tx.input()) != step.data_hash
                            {
                                return Err(
                                    "Protection transaction does not match the reviewed call"
                                        .into(),
                                );
                            }
                            if receipt.status() {
                                record.completed_steps = index + 1;
                                continue;
                            }
                            record.status = "refused".into();
                            record.message = Some(SAFE_STEP_REVERTED.into());
                            break;
                        }
                        record.status = "unknown".into();
                        break;
                    }
                    if pending.as_ref().is_some_and(|p| {
                        !["rejected", "expired", "failed", "vetoed"].contains(&p.status.as_str())
                    }) {
                        record.status = "unknown".into();
                        record.message=Some("The exact protection operation is awaiting policy review or its execution receipt.".into());
                        break;
                    }
                    #[cfg(feature = "write")]
                    if row.as_ref().is_some_and(|o| {
                        o.status == "never_broadcast"
                            && crate::reliability::first_send::of(o).is_some()
                    }) {
                        record.message = Some(TOP_UP_UNANSWERED.into());
                    }
                    record.status = match row.as_ref().map(|o| o.status.as_str()) {
                        None
                        | Some(
                            "sim_failed"
                            | "rpc_unavailable"
                            | "precondition_missing"
                            | "never_broadcast"
                            | "policy_denied"
                            | "review_expired",
                        ) => "refused",
                        _ => "unknown",
                    }
                    .into();
                    break;
                }
                if record.completed_steps == r.steps.len() {
                    record.status = "funded".into();
                }
            }
        }
        if record.status == "funded" {
            // Funded means the guardian can pay for a pause, by the shared producer the watchdog uses;
            // under the reserve is an advisory, not a reason to ask for gas again.
            let fresh = writes::guardian_funding::inspect(ctx, &r.identity).await?;
            if !fresh.guardian_level().can_act() {
                record.status = "refused".into();
                record.message = Some(NEEDS_GAS_AGAIN.into());
                record.next = Some(NEEDS_GAS_AGAIN_NEXT.into());
            } else if crate::watchdog_settings::overview(&ctx.settings, &r.identity)?["healthy"]
                == true
            {
                record.status = "confirmed".into();
            }
        }
        if !writes::guardian_funding::same_context(ctx, &self.pipeline(), &r.identity) {
            return Err("Protection context changed during recovery".into());
        }
        save(&ctx.settings.state_dir(), revision, record)
    }
    /// The approved agent-wallet transfer. One that takes an open payment's place is signed only on
    /// the enable that approved it.
    async fn send_reviewed(
        &self,
        ctx: &PipelineCtx,
        plan_id: B256,
        identity: &Identity,
        record: &Record,
    ) -> Result<Value> {
        use writes::guardian_funding as funding;
        let by_setup = record
            .consent
            .as_ref()
            .is_some_and(|c| c.approved_by.as_deref() == Some(SETUP_APPROVAL));
        let current = || {
            funding::same_context(ctx, &self.pipeline(), identity)
                && (!by_setup || self.wait_may_send(&identity.safe))
        };
        if record.review.replaces.is_some() {
            funding::execute_again(ctx.clone(), plan_id, identity, current).await
        } else {
            funding::execute(ctx.clone(), plan_id, identity, current).await
        }
    }
    async fn run_protection(
        &self,
        ctx: &PipelineCtx,
        revision: B256,
        record: &mut Record,
    ) -> Result<()> {
        let r = record.review.clone();
        let identity = &r.identity;
        if !writes::guardian_funding::same_context(ctx, &self.pipeline(), identity) {
            return Err("Protection context changed".into());
        }
        match &r.source {
            Source::OperatorNative { plan_id } => {
                record.status = "unknown".into();
                save(&ctx.settings.state_dir(), revision, record)?;
                let value = self.send_reviewed(ctx, *plan_id, identity, record).await?;
                if value["status"] != "already_funded" && value["status"] != "transfer_confirmed" {
                    record.status = "unknown".into();
                    save(&ctx.settings.state_dir(), revision, record)?;
                    // Bounded receipt polling; status reads do not retransmit.
                    let mut confirmed = false;
                    for _ in 0..30 {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        // A read that fails says nothing about the transfer; the next one may answer.
                        let Ok(value) =
                            writes::guardian_funding::status(ctx, *plan_id, identity).await
                        else {
                            continue;
                        };
                        if value["status"] == "transfer_confirmed" {
                            confirmed = true;
                            break;
                        }
                        if value["status"] == "transfer_reverted" {
                            record.status = "refused".into();
                            return Err(writes::guardian_funding::REVERTED.into());
                        }
                    }
                    if !confirmed {
                        return Err("Guardian transfer is still unverified. Reconcile its exact transaction before another funding attempt.".into());
                    }
                }
            }
            Source::SafePermission { root, .. } => {
                for (index, step) in r.steps.iter().enumerate().skip(record.completed_steps) {
                    if !writes::guardian_funding::same_context(ctx, &self.pipeline(), identity) {
                        return Err("Protection context changed".into());
                    }
                    let provider = ctx
                        .providers
                        .get(&r.chain)
                        .map_err(|_| "Funding RPC unavailable")?;
                    if crate::instructions::verify::fetch_onchain_root(provider, r.module)
                        .await
                        .map_err(|_| "Permission root unavailable")?
                        != *root
                    {
                        return Err("Reviewed Safe permission root changed".into());
                    }
                    let fresh = writes::guardian_funding::inspect(ctx, identity).await?;
                    if fresh.amount_raw.is_zero() {
                        break;
                    }
                    if fresh.amount_raw > r.amount {
                        return Err(
                            "Guardian funding requirements increased; review a fresh plan".into(),
                        );
                    }
                    let operation = format!("watchdog-protection:{revision}:{index}");
                    let budget = writes::protection_budget::BudgetReview {
                        operation_id: operation.clone(),
                        machine: identity.safe.clone(),
                        safe: identity.expected_safe,
                        chain: r.chain.clone(),
                        chain_id: identity.expected_chain_id,
                        module: r.module,
                        operator: r.operator,
                        to: step.to,
                        value: step.value,
                        calldata_hash: step.data_hash,
                        calldata_bytes: step.data_bytes,
                        gas_price_cap: r.gas_price,
                        gas_bid: r.gas_bid,
                        max_native_fee: step.fee,
                        min_operator_reserve: r
                            .steps
                            .iter()
                            .skip(index + 1)
                            .try_fold(r.reserve, |a, s| a.checked_add(s.fee))
                            .ok_or("Protection reserve exceeds uint256")?,
                        issued_at: r.issued_at,
                        // The swap is held to its quote's life (with its min_out and the quote check
                        // below); every other step to the review's own expiry, with the same root
                        // re-check above and the same gas ceiling.
                        expires_at: step_expires_at(&r, &step.call),
                    };
                    writes::protection_budget::register(&ctx.settings.state_dir(), &budget)?;
                    if let CallSpec::Swap {
                        quote_id: Some(id), ..
                    } = &step.call
                    {
                        ctx.quotes.get_fresh(id, &identity.safe).map_err(
                            |_| "Reviewed funding swap quote expired; review a new plan",
                        )?;
                    }
                    self.ensure_feeds_fresh(&identity.safe).await;
                    self.ensure_nav_fresh(&identity.safe).await;
                    let stall = writes::timings::StallMarker::new();
                    let sim = pipeline::simulate_with_policy(
                        ctx,
                        &identity.safe,
                        &step.call,
                        None,
                        r.operator,
                        ExecTarget::Mainnet,
                        &stall,
                    )
                    .await
                    .map_err(|e| crate::redact::url(&e.to_string()))?;
                    if !sim.success {
                        return Err(
                            "Safe funding simulation refused; no new transaction was submitted"
                                .into(),
                        );
                    }
                    let core = ExecuteArgsCore {
                        sim_receipt: sim.sim_receipt.id,
                        idempotency_key: operation.clone(),
                        initiator: "owner".into(),
                        target: ExecTarget::Mainnet,
                    };
                    record.status = "unknown".into();
                    save(&ctx.settings.state_dir(), revision, record)?;
                    let outcome = pipeline::execute_with_policy(
                        ctx,
                        &identity.safe,
                        &step.call,
                        core,
                        &stall,
                    )
                    .await;
                    match outcome {
                        Ok(pipeline::ExecOutcome::Executed(result))
                            if result.status == "success" =>
                        {
                            record.completed_steps = index + 1;
                            save(&ctx.settings.state_dir(), revision, record)?;
                        }
                        other => {
                            record.status = "unknown".into();
                            record.message =
                                Some(format!("Safe funding needs reconciliation for {operation}"));
                            save(&ctx.settings.state_dir(), revision, record)?;
                            return Err(match other{Err(e)=>crate::redact::url(&e.to_string()),_=>"Safe funding is awaiting policy review or transaction confirmation".into()});
                        }
                    }
                }
            }
            Source::AlreadyFunded => (),
        }
        // One shared health line with the watchdog: able to pay for a pause. A small gas rise since
        // the plan leaves it protected.
        let fresh = writes::guardian_funding::inspect(ctx, identity).await?;
        if !fresh.guardian_level().can_act() {
            return Err("Funding is complete but the guardian reserve is not verified; refresh before proceeding".into());
        }
        record.status = "funded".into();
        save(&ctx.settings.state_dir(), revision, record)?;
        if !writes::guardian_funding::same_context(ctx, &self.pipeline(), identity) {
            return Err("Protection context changed after funding".into());
        }
        let body = self.make_start(ctx, revision, record).await?;
        let current = self.pipeline();
        if !writes::guardian_funding::same_context(ctx, &current, identity) {
            return Err("Protection context changed while starting monitoring".into());
        }
        let monitoring = crate::watchdog_settings::overview(&current.settings, identity)?;
        let funded = writes::guardian_funding::inspect(&current, identity)
            .await?
            .guardian_level()
            .can_act();
        if body["status"] == "healthy" && monitoring["healthy"] == true && funded {
            record.status = "confirmed".into();
            record.message = Some(PROTECTION_ON.into());
            record.next = Some(PROTECTION_ON_NEXT.into());
            Ok(())
        } else {
            Err(AWAITING_CYCLE.into())
        }
    }
    /// Starts the watchdog for a funded record and saves how that went, before anything else is read.
    /// Local: nothing is signed or sent. An error is the owner's words for a start that wasn't made.
    /// Starts protection with what the guardian holds while its payment is still open, when that is
    /// enough at the balance and price read now. The payment stays tracked (`unknown`). Nothing is
    /// sent. Caller holds enable.lock and has just read the payment.
    async fn start_with_payment_open(
        &self,
        ctx: &PipelineCtx,
        revision: B256,
        record: &mut Record,
    ) -> bool {
        let identity = record.review.identity.clone();
        if record.status != "unknown"
            || record.start_made()
            || !record.consent.as_ref().is_some_and(|c| c.approved)
            || self.protection_watching(&identity)
            || can_start_now(ctx, &record.review).await != Some(true)
            || self.turned_off_words().is_some()
            || !writes::guardian_funding::same_context(ctx, &self.pipeline(), &identity)
        {
            return false;
        }
        let made = self.start_watchdog(&identity).await;
        // Turned off while the start was on its way: turned off wins, and it isn't a failure.
        if made.is_err() && self.turned_off_words().is_some() {
            return false;
        }
        let start = record.start.get_or_insert_default();
        start.made = made.is_ok();
        start.payment_open = made.is_ok();
        start.failed = made.as_ref().err().map(|why| why.owner_words().into());
        if save(&ctx.settings.state_dir(), revision, record).is_err() || made.is_err() {
            return false;
        }
        record_protection_event(
            ctx,
            &record.review,
            "ProtectionStartedPaymentOpen",
            revision,
        );
        true
    }
    /// Closes a payment the guardian no longer needs, within what was approved for it. Answers with
    /// what the person is told or asked, and whether the payment is needed after all.
    async fn close_unneeded(
        &self,
        ctx: &PipelineCtx,
        plan_id: B256,
        record: &Record,
        agreed: Option<U256>,
    ) -> (Value, bool) {
        use writes::guardian_funding as funding;
        let identity = &record.review.identity;
        // Only an approval of the text that said so covers it.
        let covered = record
            .consent
            .as_ref()
            .is_some_and(|c| c.approved && c.text == Some(ApprovedText::PlanWithClosing));
        let answer = funding::close(ctx.clone(), plan_id, identity, covered, agreed, || {
            funding::same_context(ctx, &self.pipeline(), identity)
        })
        .await;
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) => return (json!({"status": "not_closed", "words": why}), false),
        };
        match answer["status"].as_str() {
            // Asked to close it: the yes was to no longer sending it, so it isn't sent either.
            Some(funding::STILL_NEEDED) if agreed.is_some() => {
                return (
                    json!({"status": "not_closed", "words": NEEDED_AGAIN_WORDS}),
                    false,
                );
            }
            Some(funding::STILL_NEEDED) => return (Value::Null, true),
            Some(funding::PAYMENT_CLOSING) => {
                record_protection_event(ctx, &record.review, "ProtectionPaymentClosing", plan_id);
            }
            _ => {}
        }
        (close_payment(&answer, &record.review), false)
    }
    /// What a plan read says about closing the current record's payment. It sends nothing, and a read
    /// that fails says nothing.
    async fn payment_outlook(&self, ctx: &PipelineCtx, identity: &Identity) -> Value {
        use writes::guardian_funding as funding;
        let Ok(Some((_, record))) = latest(ctx, identity) else {
            return Value::Null;
        };
        let Source::OperatorNative { plan_id } = record.review.source else {
            return Value::Null;
        };
        if !matches(ctx, identity, &record.review)
            || !(funding::is_closing(ctx, plan_id)
                || (record.status == "unknown" && guardian_funded_now(ctx, &record.review).await))
        {
            return Value::Null;
        }
        match funding::closing_outlook(ctx, plan_id, identity).await {
            Ok(Some(answer)) => close_payment(&answer, &record.review),
            _ => Value::Null,
        }
    }
    async fn make_start(
        &self,
        ctx: &PipelineCtx,
        revision: B256,
        record: &mut Record,
    ) -> Result<Value> {
        let identity = record.review.identity.clone();
        let state = ctx.settings.state_dir();
        let mut failure = WatchdogStart::NeverMade;
        if self.turned_off_words().is_none() {
            match self.start_watchdog(&identity).await {
                Ok(body) => {
                    record.status = "funded".into();
                    record.start.get_or_insert_default().made = true;
                    record.message = Some(AWAITING_CYCLE.into());
                    record.next = None;
                    save(&state, revision, record)?;
                    return Ok(body);
                }
                Err(why) => failure = why,
            }
        }
        // Also when it was turned off while the start was on its way: the start gate refused it.
        if let Some(off) = self.turned_off_words() {
            // Funded as approved; turning protection on again is the person's to ask for.
            record.status = "funded".into();
            record.message = Some(off.clone());
            record.next = Some(TURNED_OFF_NEXT.into());
            save(&state, revision, record)?;
            return Err(off);
        }
        // The funding is done; only the watchdog didn't start. Kept as its own state with the start
        // error, never as the "wait a minute" of a watchdog that runs.
        watchdog_failed(record, &identity, &failure);
        save(&state, revision, record)?;
        Err(failure.owner_words().into())
    }
    /// What a plan read says of a payment whose enable ended before protection was started: that it
    /// didn't start, unless a watchdog covers this Safe or a person turned it off. Starts nothing.
    fn settle_missing_start(&self, identity: &Identity, record: &mut Record) {
        if record.status != "funded" || record.start_made() {
            return;
        }
        if let Some(off) = self.turned_off_words() {
            record.message = Some(off);
            record.next = Some(TURNED_OFF_NEXT.into());
        } else if self.protection_watching(identity) {
            record.start.get_or_insert_default().made = true;
        } else {
            watchdog_failed(record, identity, &WatchdogStart::NeverMade);
        }
    }
    /// Re-checks a `funded` review for completion, and makes the watchdog start it still lacks.
    /// Signs and sends nothing, so the original consent covers it. A guardian that needs
    /// gas again is resolved like reconciliation resolves it: review the current plan.
    async fn confirm_funded_protection(
        &self,
        ctx: &PipelineCtx,
        revision: B256,
        record: &mut Record,
    ) -> Result<()> {
        if record.status != "funded" && record.status != FUNDED_WATCHDOG_FAILED {
            return Ok(());
        }
        let identity = record.review.identity.clone();
        if let Some(off) = self.turned_off_words() {
            record.status = "funded".into();
            record.message = Some(off);
            record.next = Some(TURNED_OFF_NEXT.into());
            return save(&ctx.settings.state_dir(), revision, record);
        }
        if !writes::guardian_funding::same_context(ctx, &self.pipeline(), &identity) {
            return Err("Protection context changed".into());
        }
        let funded = writes::guardian_funding::inspect(ctx, &identity)
            .await?
            .guardian_level()
            .can_act();
        // A watchdog that didn't start, or that nothing started, is started here (local; nothing is
        // sent). It is waited on only once a start was made.
        if funded
            && (record.status == FUNDED_WATCHDOG_FAILED
                || !(record.start_made() || self.protection_watching(&identity)))
            && self.make_start(ctx, revision, record).await.is_err()
        {
            // The record says why, also when a person turned protection off meanwhile.
            return Ok(());
        }
        if !funded {
            record.status = "refused".into();
            record.message = Some(NEEDS_GAS_AGAIN.into());
            record.next = Some(NEEDS_GAS_AGAIN_NEXT.into());
        } else if crate::watchdog_settings::overview(&ctx.settings, &identity)?["healthy"] == true {
            record.status = "confirmed".into();
            record.message = Some(PROTECTION_ON.into());
            record.next = Some(PROTECTION_ON_NEXT.into());
        } else {
            record.start.get_or_insert_default().made = true;
            record.message = Some(AWAITING_CYCLE.into());
            record.next = None;
        }
        if !writes::guardian_funding::same_context(ctx, &self.pipeline(), &identity) {
            return Err("Protection context changed".into());
        }
        save(&ctx.settings.state_dir(), revision, record)
    }
}

impl Service {
    /// Starts (or reuses) the watchdog for this Safe, waiting at most [`WATCHDOG_START_WITHIN`]: a
    /// watchdog that stops answering (stopped, hung) ends as [`WatchdogStart::NotAnswering`] instead
    /// of holding enable open. Only local work runs here; nothing is sent, so a retry is safe. It
    /// never turns on what a person turned off, also not when that happens on the way.
    async fn start_watchdog(
        &self,
        identity: &Identity,
    ) -> std::result::Result<Value, WatchdogStart> {
        #[cfg(test)]
        if let Some(answer) = stand_in_start_for_test(&self.settings().state_dir()) {
            return answer;
        }
        let args = super::PrepareWatchdogArgs {
            machine: Some(identity.safe.clone()),
            expected_safe: Some(identity.expected_safe),
            expected_chain_id: Some(identity.expected_chain_id),
        };
        let started = self
            .prepare_watchdog_bounded(args, StartAs::Along)
            .await
            .ok_or(WatchdogStart::NotAnswering)?
            .map_err(|e| WatchdogStart::Failed(crate::redact::scrub(&e.message)))?;
        let body = first_json(&started)
            .ok_or_else(|| WatchdogStart::Failed("Its answer could not be read.".into()))?;
        // An answer, but not a start.
        if body["status"] == "needs_gas" {
            return Err(WatchdogStart::Failed(
                "The protection wallet needs network fees first.".into(),
            ));
        }
        Ok(body)
    }

    /// prepare_watchdog, waiting at most [`WATCHDOG_START_WITHIN`]. `None` is a start that gave no
    /// answer in time (stopped or hung watchdog); its task is aborted. Every caller of the start goes
    /// through here, so none of them can be held open by a watchdog that stopped answering.
    pub(crate) async fn prepare_watchdog_within(
        &self,
        args: super::PrepareWatchdogArgs,
    ) -> Option<std::result::Result<rmcp::model::CallToolResult, rmcp::ErrorData>> {
        self.prepare_watchdog_bounded(args, StartAs::ByName).await
    }
    /// See [`StartAs`].
    pub(crate) async fn prepare_watchdog_bounded(
        &self,
        args: super::PrepareWatchdogArgs,
        why: StartAs,
    ) -> Option<std::result::Result<rmcp::model::CallToolResult, rmcp::ErrorData>> {
        let service = self.clone();
        // Its own task, so the limit still fires on another worker if the start blocks its thread.
        let mut start = tokio::spawn(async move { service.prepare_watchdog_as(args, why).await });
        match tokio::time::timeout(WATCHDOG_START_WITHIN, &mut start).await {
            Ok(Ok(started)) => Some(started),
            Ok(Err(join)) => Some(Err(rmcp::ErrorData::internal_error(
                format!("The watchdog start stopped unexpectedly ({join})."),
                None,
            ))),
            Err(_) => {
                start.abort();
                None
            }
        }
    }

    /// "Protection has been turned off on this computer …, so it wasn't started." while a person's
    /// turn-off holds and nothing runs. Every step that only starts protection along the way asks
    /// this first; prepare_watchdog itself is how it is turned on again.
    fn turned_off_words(&self) -> Option<String> {
        let off = crate::watchdog_autostart::turned_off_words(&self.settings().state_dir())?;
        Some(format!("{off}, so it wasn't started."))
    }

    /// The watchdog start as a part of another step (a top-up, a setup run): it never turns on
    /// protection that a person turned off here.
    pub(crate) async fn start_watchdog_along(
        &self,
        args: super::PrepareWatchdogArgs,
    ) -> std::result::Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        let identity = serde_json::json!({
            "safe": args.machine,
            "expected_safe": args.expected_safe,
            "expected_chain_id": args.expected_chain_id,
        });
        if let Some(answer) = self.turned_off_answer(&identity) {
            return Ok(answer);
        }
        match self.prepare_watchdog_bounded(args, StartAs::Along).await {
            // Turned off while the start was on its way: the start gate refused it.
            Some(Err(e)) => self.turned_off_answer(&identity).ok_or(e),
            Some(started) => started,
            None => Ok(rmcp::model::CallToolResult::success(vec![
                rmcp::model::Content::text(watchdog_not_answering(identity).to_string()),
            ])),
        }
    }
    /// The answer of a step that would start protection while a person has it turned off.
    pub(crate) fn turned_off_answer(
        &self,
        identity: &Value,
    ) -> Option<rmcp::model::CallToolResult> {
        let answer = serde_json::json!({
            "status": "turned_off",
            "turned_off": true,
            "reason": self.turned_off_words()?,
            "next": TURNED_OFF_NEXT,
            "next_action": {"tool": "prepare_watchdog", "args": identity},
        });
        Some(rmcp::model::CallToolResult::success(vec![
            rmcp::model::Content::text(answer.to_string()),
        ]))
    }

    /// prepare_watchdog for callers that hand its answer on: bounded like
    /// [`Self::prepare_watchdog_within`], and a start that gives no answer in time is a normal
    /// answer ([`watchdog_not_answering`]), never an error that drops what the caller already did.
    pub(crate) async fn prepare_watchdog_or_not_answering(
        &self,
        args: super::PrepareWatchdogArgs,
    ) -> std::result::Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        let identity = serde_json::json!({
            "safe": args.machine,
            "expected_safe": args.expected_safe,
            "expected_chain_id": args.expected_chain_id,
        });
        match self.prepare_watchdog_within(args).await {
            Some(started) => started,
            None => Ok(rmcp::model::CallToolResult::success(vec![
                rmcp::model::Content::text(watchdog_not_answering(identity).to_string()),
            ])),
        }
    }
}

impl Service {
    /// The watchdog start after a guardian top-up, as the `watchdog` part of fund_guardian's
    /// answer. Bounded, so the top-up's answer (its transaction outcome) is always given.
    pub(crate) async fn watchdog_after_funding(
        &self,
        args: super::PrepareWatchdogArgs,
    ) -> serde_json::Value {
        match self.start_watchdog_along(args).await {
            Ok(v) => first_json(&v).unwrap_or_default(),
            Err(e) => serde_json::json!({"status":"blocked","reason":e.message}),
        }
    }

    /// The watchdog start a scoped setup run makes when the guardian already has its gas, as the
    /// run's `protection` part. Bounded, so the setup run's answer is always given.
    pub(crate) async fn scoped_run_protection(
        &self,
        args: super::PrepareWatchdogArgs,
    ) -> serde_json::Value {
        let identity = serde_json::json!({"safe":args.machine,"expected_safe":args.expected_safe,
            "expected_chain_id":args.expected_chain_id});
        match self.start_watchdog_along(args).await {
            Ok(r) => first_json(&r).unwrap_or_else(|| serde_json::json!({"status":"unknown"})),
            Err(e) => serde_json::json!({"status":"blocked","reason":e.message,
                "next_action":{"tool":"prepare_watchdog","args":identity}}),
        }
    }
}

/// Rounds that ended before they could be saved with the record (another request held the lock), and
/// until when the next one waits, by revision.
type SkippedRounds = std::collections::BTreeMap<B256, (usize, i64)>;

impl Service {
    /// Makes the start of an approved enable whose request ended before protection started, for
    /// example because the payment arrived later or Orbit was restarted. In the acting process.
    pub(crate) fn spawn_approved_start_watch(&self) {
        static SPAWNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if SPAWNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let service = self.clone();
        handle.spawn(async move {
            let mut skipped = SkippedRounds::new();
            loop {
                // Only local records are read until a round is due.
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                let now = chrono::Utc::now().timestamp();
                service.approved_starts_once(&mut skipped, now).await;
                service.top_up_waits_once(now).await;
            }
        });
    }
    /// One pass of [`Self::spawn_approved_start_watch`]. It looks only at the latest enable the owner
    /// approved for a Safe, never at a plan; it signs, sends and asks for nothing. Every round
    /// counts, also one that finds the lock held or a read failing, so it always ends. Returns the
    /// starts it made.
    async fn approved_starts_once(&self, skipped: &mut SkippedRounds, now: i64) -> usize {
        let ctx = self.pipeline();
        let state = ctx.settings.state_dir();
        let mut made = 0;
        for (safe, cfg) in &ctx.settings.machines {
            let Some(expected_chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
                continue;
            };
            let identity = Identity {
                safe: safe.clone(),
                expected_safe: cfg.safe,
                expected_chain_id,
            };
            let Ok(Some((revision, record))) = latest(&ctx, &identity) else {
                continue;
            };
            let Some(start) = &record.start else {
                continue;
            };
            let (extra, until) = skipped.get(&revision).copied().unwrap_or_default();
            let rounds = start.rounds + extra;
            if rounds >= START_ROUND_PAUSES_S.len()
                || now < start.next_at.max(until)
                || !self.renewal_check_may_act()
                || !self.start_is_orbits_to_make(&ctx, &identity, &record)
            {
                continue;
            }
            let Some(_enable) = enable_lock_soon(&state).await else {
                skipped.insert(revision, (extra + 1, Start::after(rounds + 1, now).next_at));
                continue;
            };
            skipped.remove(&revision);
            if self
                .approved_start_round(&ctx, &identity, revision, rounds + 1, now)
                .await
            {
                made += 1;
            }
        }
        made
    }
    /// Caller holds enable.lock. Everything is checked again under it.
    async fn approved_start_round(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        revision: B256,
        rounds: usize,
        now: i64,
    ) -> bool {
        let ours = |record: &Record| {
            self.renewal_check_may_act() && self.start_is_orbits_to_make(ctx, identity, record)
        };
        let Ok(Some((current, mut record))) = latest(ctx, identity) else {
            return false;
        };
        if current != revision || !ours(&record) {
            return false;
        }
        // Counted before anything else, so a round that is cut short is not repeated. Why an earlier
        // start failed is kept until another one is tried.
        record.start = Some(Start {
            failed: record.start.take().and_then(|s| s.failed),
            ..Start::after(rounds, now)
        });
        if save(&ctx.settings.state_dir(), revision, &record).is_err() {
            return false;
        }
        // Reads whether exactly this enable's payment is there; it never sends it again.
        if self
            .reconcile_protection(ctx, revision, &mut record)
            .await
            .is_err()
            || !ours(&record)
        {
            return false;
        }
        if record.status == "unknown" {
            return self
                .start_with_payment_open(ctx, revision, &mut record)
                .await;
        }
        // A payment that was closed brought nothing, so what the guardian holds decides.
        let closed = matches!(&record.review.source, Source::OperatorNative { plan_id }
            if writes::guardian_funding::is_closing(ctx, *plan_id));
        if !["funded", FUNDED_WATCHDOG_FAILED].contains(&record.status.as_str())
            || (closed && can_start_now(ctx, &record.review).await != Some(true))
            || !ours(&record)
            || self.make_start(ctx, revision, &mut record).await.is_err()
        {
            return false;
        }
        record_protection_event(
            ctx,
            &record.review,
            "ProtectionStartedAfterPayment",
            revision,
        );
        let _ = self
            .confirm_funded_protection(ctx, revision, &mut record)
            .await;
        true
    }
    /// Whether the start `record` lacks is one Orbit may make by itself: an enable the owner
    /// approved, for this very scope, that no start was made for; not turned off by a person, and no
    /// watchdog has covered this Safe before (one that ran and stopped is not this check's business).
    fn start_is_orbits_to_make(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        record: &Record,
    ) -> bool {
        let state = ctx.settings.state_dir();
        record.start.as_ref().is_some_and(|s| !s.made)
            && record.consent.as_ref().is_some_and(|c| c.approved)
            && ["running", "unknown", "funded", FUNDED_WATCHDOG_FAILED]
                .contains(&record.status.as_str())
            && matches(ctx, identity, &record.review)
            && writes::guardian_funding::same_context(ctx, &self.pipeline(), identity)
            && crate::watchdog_autostart::turned_off(&state).is_none()
            && crate::watchdog_settings::scope(&ctx.settings, identity).is_ok_and(|scope| {
                crate::watchdog_runtime::load(&state).is_none_or(|c| !c.scopes.contains(&scope))
            })
    }
    /// Whether a plan read leaves the start to [`Self::approved_starts_once`]: a round is left and
    /// not overdue, and some Orbit is there to make it.
    fn start_awaited(
        &self,
        ctx: &PipelineCtx,
        identity: &Identity,
        record: &Record,
        now: i64,
    ) -> bool {
        record.start.as_ref().is_some_and(|s| {
            s.rounds < START_ROUND_PAUSES_S.len() && now <= s.next_at + START_ROUND_LATE_S
        }) && self.start_is_orbits_to_make(ctx, identity, record)
            && (self.renewal_check_may_act()
                || crate::single_instance::acting_holder(&ctx.settings.state_dir()).is_some())
    }
}

/// What the person reads about closing a payment, for a plan read and for an enable alike.
fn close_payment(answer: &Value, review: &Review) -> Value {
    use writes::guardian_funding as funding;
    match answer["status"].as_str() {
        Some(funding::CLOSE_NEEDS_YES) => {
            let raw = answer["close_fee_max_raw"].as_str().unwrap_or_default();
            let fee = raw
                .parse::<U256>()
                .ok()
                .and_then(|raw| crate::tools::write_tools::raw_amount_to_human(&raw, 18))
                .unwrap_or_default();
            let words = format!(
                "The earlier payment is no longer needed. Until it's closed, your agent can't send anything else on {}. If you close it, Orbit no longer sends that payment. Closing costs a network fee of at most {fee} {}.",
                crate::kit_chain::display_name(&review.chain),
                review.native_symbol
            );
            json!({"status": "not_needed", "feeMaxBaseUnits": raw, "feeMax": fee, "words": words})
        }
        Some(funding::PAYMENT_CLOSING) => json!({"status": "closing", "words": CLOSING_WORDS}),
        Some(funding::PAYMENT_CLOSED) => json!({"status": "closed", "words": CLOSED_WORDS}),
        Some("transfer_confirmed") => json!({"status": "arrived", "words": ARRIVED_WORDS}),
        _ => Value::Null,
    }
}
/// The activity line for a step of turning protection on, once for each `of`.
fn record_protection_event(ctx: &PipelineCtx, review: &Review, kind: &str, of: B256) {
    let row = crate::indexer::EventRow {
        machine: review.identity.safe.clone(),
        block: 0,
        tx_hash: format!("{kind}:{of}"),
        log_index: 0,
        kind: kind.into(),
        initiator: "system".into(),
        payload_json: json!({"activity_chain": review.chain,
            "activity_safe_address": review.identity.expected_safe})
        .to_string(),
        ts_unix: Some(chrono::Utc::now().timestamp()),
    };
    if let Err(error) = ctx
        .indexer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert_event(&row)
    {
        tracing::warn!(%error, kind, "a protection step could not be recorded");
    }
}
/// enable.lock for a background round: a plan read holds it only for a moment, so it is asked for a
/// few seconds long.
async fn enable_lock_soon(state: &Path) -> Option<crate::file_lock::ExclusiveFileLock> {
    for _ in 0..ENABLE_LOCK_TRIES {
        if let Ok(held) = lock(state) {
            return Some(held);
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    None
}
const ENABLE_LOCK_TRIES: usize = if cfg!(test) { 1 } else { 10 };

/// The first text part of a tool answer that parses as JSON.
pub(super) fn first_json(result: &rmcp::model::CallToolResult) -> Option<serde_json::Value> {
    result
        .content
        .iter()
        .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
}

/// The answer for a watchdog start that gave no answer within [`WATCHDOG_START_WITHIN`]: the
/// start can be asked again with the same arguments, and nothing was sent by it.
pub(crate) fn watchdog_not_answering(identity: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "status": "not_answering",
        "watchdog_not_answering": true,
        "reason": WatchdogStart::NotAnswering.reason(),
        "next_action": {"tool": "prepare_watchdog", "args": identity},
    })
}

/// How long enable waits for the watchdog to start. Above the longest bounded wait inside the start
/// (gas reads, the extension and startup polls), so it only cuts a watchdog that stopped answering.
#[cfg(not(test))]
pub(crate) const WATCHDOG_START_WITHIN: std::time::Duration = std::time::Duration::from_secs(90);
#[cfg(test)]
pub(crate) const WATCHDOG_START_WITHIN: std::time::Duration = std::time::Duration::from_millis(200);

/// Test hook: the state dirs whose watchdog start never answers, like a stopped (SIGSTOP)
/// watchdog. A shared list, not a thread_local, so the hang is seen on any worker thread of a
/// multi-thread runtime; keyed by state dir, so tests running side by side never hang each other.
/// Read at the top of prepare_watchdog, so every caller of the start sees the hang.
#[cfg(test)]
static HUNG_WATCHDOG_STATES: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

/// Test hook: whether the watchdog start for this state dir must never answer.
#[cfg(test)]
pub(crate) fn watchdog_start_hangs_for_test(state_dir: &std::path::Path) -> bool {
    HUNG_WATCHDOG_STATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|hung| hung == state_dir)
}

/// Test guard: while held, the watchdog start for this state dir never answers; cleared on drop.
#[cfg(test)]
pub(crate) struct HungWatchdogForTest(std::path::PathBuf);
#[cfg(test)]
impl HungWatchdogForTest {
    pub(crate) fn new(state_dir: std::path::PathBuf) -> Self {
        HUNG_WATCHDOG_STATES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(state_dir.clone());
        Self(state_dir)
    }
}
#[cfg(test)]
impl Drop for HungWatchdogForTest {
    fn drop(&mut self) {
        let mut hung = HUNG_WATCHDOG_STATES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = hung.iter().position(|dir| *dir == self.0) {
            hung.remove(at);
        }
    }
}

/// Test hook: what a start for a state dir answers instead of starting a process.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq)]
enum StandIn {
    Starts,
    #[allow(dead_code)]
    Fails,
    /// A person turns protection off while the start is on its way, so the start gate refuses it.
    #[allow(dead_code)]
    TurnedOffMeanwhile,
}
#[cfg(test)]
static STAND_IN_STARTS: std::sync::Mutex<Vec<(PathBuf, StandIn, usize)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(test)]
fn stand_in_start_for_test(state: &Path) -> Option<std::result::Result<Value, WatchdogStart>> {
    let mut all = STAND_IN_STARTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, answer, asked) = all.iter_mut().find(|(dir, ..)| dir == state)?;
    *asked += 1;
    Some(match answer {
        StandIn::Starts => Ok(json!({"status": "starting_or_blocked"})),
        StandIn::Fails => Err(WatchdogStart::Failed("no program".into())),
        StandIn::TurnedOffMeanwhile => {
            let marker = crate::watchdog_runtime::directory(state).join("turned-off.json");
            crate::watchdog_config::save(&marker, b"{\"since\":1}").unwrap();
            Err(WatchdogStart::Failed("turned off".into()))
        }
    })
}

/// Why the watchdog did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WatchdogStart {
    /// The start answered with an error, in plain text.
    Failed(String),
    /// The start gave no answer within [`WATCHDOG_START_WITHIN`].
    NotAnswering,
    /// Nothing started it: the payment was confirmed only after its enable had ended.
    NeverMade,
}

impl WatchdogStart {
    /// The owner's words for it.
    fn owner_words(&self) -> &'static str {
        match self {
            Self::Failed(_) | Self::NeverMade => WATCHDOG_START_FAILED,
            Self::NotAnswering => WATCHDOG_NOT_ANSWERING,
        }
    }
    /// The reason, for the agent's step.
    fn reason(&self) -> String {
        match self {
            Self::Failed(reason) => reason.clone(),
            Self::NotAnswering => format!(
                "The watchdog is not answering (no answer within {} s); it may be stopped or hung, so restart it.",
                WATCHDOG_START_WITHIN.as_secs()
            ),
            Self::NeverMade => {
                "Its payment was confirmed only after the request had ended, so nothing started it."
                    .into()
            }
        }
    }
}

/// A funded review whose watchdog didn't start: the owner's words, and the agent's step with the
/// start error and this Safe's identity.
fn watchdog_failed(record: &mut Record, identity: &Identity, failure: &WatchdogStart) {
    record.status = FUNDED_WATCHDOG_FAILED.into();
    record.message = Some(failure.owner_words().into());
    let fix = if matches!(failure, WatchdogStart::NeverMade) {
        "Call"
    } else {
        "Fix that, then call"
    };
    record.next = Some(format!(
        "The watchdog did not start: {} {fix} prepare_watchdog with safe={}, expected_safe={}, expected_chain_id={} (or enable_guardian_protection again with this revision, which starts it). Nothing is sent again.",
        failure.reason(),
        identity.safe,
        identity.expected_safe,
        identity.expected_chain_id
    ));
}

/// Said when the watchdog's check of this Safe confirmed protection. It is stored with the enable,
/// so [`with_live_state`] replaces it whenever the watchdog isn't confirming now.
const PROTECTION_ON: &str = "Protection is on. It watches your wallet from this computer and can pause your agent if something looks wrong.";
const PROTECTION_NOT_CONFIRMED_NOW: &str = "Protection was turned on, but Orbit can't confirm it is running right now. Ask your agent to check it.";
/// The matching `next`, stored and replaced the same way.
const PROTECTION_ON_NEXT: &str =
    "Protection is on. Now `get_onboarding_status` and give the completion summary.";
const PROTECTION_NOT_CONFIRMED_NEXT: &str = "Orbit can't confirm the watchdog right now. Read watchdog_now and follow its fix, then `get_onboarding_status`. Don't tell the user protection is on until it is confirmed.";

/// When one step of a reviewed plan stops being sendable. The conversion swap is held to its quote's
/// life (`expires_at` was cut to it); every other step, the top-up after the swap included, to the
/// review's own expiry. A swap whose receipt came slowly must not leave the guardian unfunded.
fn step_expires_at(r: &Review, call: &CallSpec) -> i64 {
    match call {
        CallSpec::Swap { .. } => r.expires_at,
        _ => r.steps_expire_at.unwrap_or(r.expires_at),
    }
}

/// The agent's step for a plan ready to enable that nothing the owner approved covers: ask first.
/// A plan that already says what to do (a refresh, a wait) keeps its own `next`.
fn ask_first_next(v: &Value) -> Option<String> {
    if v["available"] != true || !v["next"].is_null() {
        return None;
    }
    let conversion = v["conversion"]["input_asset"]
        .as_str()
        .map(|token| format!("This top-up first converts some of the wallet's {token} to wrapped ETH, which the setup's approval doesn't cover. "))
        .unwrap_or_default();
    Some(format!("{conversion}{ASK_FIRST_NEXT}"))
}

/// The agent's step when nothing the owner approved covers the plan.
pub(crate) const ASK_FIRST_NEXT: &str = "What the owner approved doesn't cover this plan, so ask first: show the owner its plain figures and, once they approve, call enable_guardian_protection with this revision. Nothing has been sent.";

/// The plan when its Safe top-up doesn't fit the agent's hourly action limit until `at`: nothing
/// is preapproved for now (the page sends nothing by itself), the plain line says when and what is
/// true meanwhile, and next says not to enable before then.
fn hold_for_hourly_limit(v: &mut Value, at: i64, limit: u64, need: u64, watching: bool) {
    let status = crate::tools::onboard_tools::needs_gas_status_sentence(watching);
    v["already_approved_by"] = Value::Null;
    // A limit below what the top-up needs never frees: say so, with the facts that would let it go.
    // A press on the owner's page goes through the same policy gate, so it isn't named as a way out.
    if at == i64::MAX {
        let actions = if limit == 1 { "action" } else { "actions" };
        // The conversion is named only when the plan has one.
        let conversion = v["conversion"]["input_asset"].is_string();
        let parts = if conversion {
            " (a conversion and the top-up)"
        } else {
            ""
        };
        v["plain"]["hourly_limit"] = json!(format!(
            "Your agent's limit of {limit} {actions} an hour is too low for this top-up, which needs {need}{parts}. {status}"
        ));
        let unwrapped = if conversion {
            "when the wallet holds wrapped ETH, so no conversion is needed, or "
        } else {
            ""
        };
        v["next"] = json!(format!(
            "The Safe top-up needs {need} actions in one hour, more than the agent's hourly limit allows. Show the owner the plan's plain figures. It can go through {unwrapped}when the hourly limit allows {need} actions."
        ));
        return;
    }
    let when = chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_else(|| "a later hour".into());
    v["safe_top_up_possible_at"] = json!(at);
    v["plain"]["hourly_limit"] = json!(format!(
        "Your wallet can top up the protection wallet again at {when} UTC: your agent's limit of {limit} actions an hour is used up until then. {status}"
    ));
    v["next"] = json!(format!(
        "The Safe top-up doesn't fit the agent's hourly action limit until {when} UTC (safe_top_up_possible_at). Don't call enable before then; read get_protection_plan again at that time."
    ));
}

/// The rule over the plan's route, apart from where it is read.
fn preapproval(
    route: &str,
    conversion: bool,
    plan_covers: impl FnOnce() -> Option<bool>,
) -> Option<&'static str> {
    match route {
        "safe_permission" if !conversion => Some("setup_permission"),
        "already_funded" => Some("nothing_to_send"),
        "operator_native" if plan_covers() == Some(true) => Some("spending_plan"),
        _ => None,
    }
}

/// The agent's next step for what covers the plan. Under the spending plan the guardian is funded
/// by run_funding_plan (held to the signed line), never by enable, which would pay outside the
/// line's accounting.
fn preapproved_next(by: &str) -> &'static str {
    match by {
        "spending_plan" => PLAN_PAYS_FIRST_NEXT,
        SETUP_APPROVAL => SETUP_APPROVAL_NEXT,
        _ => PREAPPROVED_NEXT,
    }
}

/// The agent's step when the owner's setup approval covers turning protection on, which it does once.
pub(crate) const SETUP_APPROVAL_NEXT: &str = "The owner approved turning protection on with their setup, for this first time only (see already_approved_by): call enable_guardian_protection with this revision now. Any later top-up of the guardian needs the owner's approval as usual.";

/// The agent's step when the owner's earlier approval covers it.
pub(crate) const PREAPPROVED_NEXT: &str = "What the owner already approved covers this (see already_approved_by): call enable_guardian_protection with this revision now, without asking again. If it refuses, or answers with a new plan, show the owner that plan and ask, as before.";

/// Enable's refusal while the plan holds the guardian's gas.
pub(crate) const PLAN_PAYS_GUARDIAN: &str = "The spending plan the owner approved pays the guardian's gas, so nothing was sent here. Call run_funding_plan, then read get_protection_plan again and enable with the revision it shows.";

/// The guardian's gas is in the approved spending plan.
pub(crate) const PLAN_PAYS_FIRST_NEXT: &str = "The spending plan the owner approved covers the guardian's gas: call run_funding_plan, which pays it within the approved line, then read get_protection_plan again. It then shows the guardian already funded, and enable_guardian_protection with the revision it shows needs no money and no new ask. Do not call enable_guardian_protection with this revision.";

/// A funded guardian whose watchdog has not yet reported a fresh check. Says what to do instead
/// of repeating the same state forever. Owner words; the agent's step is [`AWAITING_CYCLE_NEXT`].
const AWAITING_CYCLE: &str = "Your guardian has its gas. The watchdog has not finished a fresh check of this Safe yet, so protection is not confirmed. Try again in a minute; nothing is sent again.";

/// A funded review whose watchdog start failed (a distinct state, so it never reads as the wait
/// for a running watchdog's first check).
const FUNDED_WATCHDOG_FAILED: &str = "funded_watchdog_failed";

/// The owner's words for it: plain, no technical reason (that is in `next`, for the agent).
const WATCHDOG_START_FAILED: &str = "Your guardian has its gas, but protection couldn't start on this computer yet. Nothing was sent again.";

/// The owner's words when the watchdog gave no answer in time (a distinct, typed reason from a start
/// that answered with an error).
pub(crate) const WATCHDOG_NOT_ANSWERING: &str = "Your guardian has its gas, but the watchdog on this computer is not answering, so protection couldn't start yet. Nothing was sent again.";

/// The agent's step while protection is turned off on this computer by a person.
const TURNED_OFF_NEXT: &str = "A person turned protection off on this computer. Tell the user it is off. Only when they want it on, call prepare_watchdog for this Safe.";
/// The payment is there and Orbit's own check is about to make the start.
const START_COMING: &str =
    "Your protection wallet has its network fees. Orbit is starting protection now.";
/// The payment never showed up in Orbit's own rounds.
/// The guardian held enough to start while the payment for it was still open.
const CLOSING_WORDS: &str =
    "The earlier payment is no longer needed. Orbit is closing it and pays only the network fee.";
/// Another action of the person's was sent at the payment's transaction number.
const PAYMENT_GAVE_WAY: &str = "Protection is off. Its payment didn't go through, because another transaction went first. Approve protection again to turn it on.";
const CONNECTIONS_SILENT_NEXT: &str = "Tell the user connections_silent.words. The connection has to answer again or be replaced in Orbit's settings; then read get_protection_plan again.";
/// The payment gave way, and nothing at its transaction number is final yet.
const PAYMENT_WAITS: &str = "Protection is off. Another action of yours went ahead of its payment, and Orbit is waiting for the network to confirm that action.";
const NEEDED_AGAIN_WORDS: &str = "The earlier payment is needed again, because your protection wallet is low on network fees. So it wasn't closed, and nothing was sent.";
const NOTHING_TO_CLOSE_WORDS: &str = "There is no open payment to close, so nothing was sent.";
const CLOSED_WORDS: &str = "The earlier payment was closed. Only the network fee was paid.";
const ARRIVED_WORDS: &str = "The earlier payment went through after all, so it wasn't closed.";
const CLOSE_ASK_NEXT: &str = "Tell the user close_payment.words and ask whether to close the earlier payment. Only after they agree, call enable_guardian_protection again with this revision and close_fee_max set to close_payment.feeMaxBaseUnits.";
const STARTED_PAYMENT_OPEN: &str = "Protection was started. The earlier payment is still open.";
const START_FAILED_PAYMENT_OPEN_NEXT: &str = "The watchdog did not start, and the earlier payment is still open. Call enable_guardian_protection again with this revision, which tries the start again.";
const START_CHECKS_ENDED: &str = "Protection is off. Its payment isn't confirmed yet.";
const START_CHECKS_ENDED_NEXT: &str = "Protection is off: its payment was never confirmed, and Orbit no longer checks by itself. Tell the user. Reading get_protection_plan checks the payment again and sends nothing; once it is confirmed, the plan says how to start protection.";
const START_COMING_NEXT: &str = "The payment arrived and Orbit is starting protection by itself. Read get_protection_plan again in a minute; nothing is sent. Don't tell the user protection is on until it is confirmed.";
/// The agent's step while a funded review waits for its first fresh cycle.
const AWAITING_CYCLE_NEXT: &str = "Call enable_guardian_protection again with this same revision in a minute; it confirms once the watchdog reports a fresh check. If it is still not confirmed, read get_protection_plan and call enable_guardian_protection with the revision it shows.";

/// The guardian used its gas again after the earlier step finished. Owner words; the agent's
/// step is [`NEEDS_GAS_AGAIN_NEXT`].
const NEEDS_GAS_AGAIN: &str = "The earlier step is finished, but your guardian needs a little more gas again before protection can be confirmed.";

const NEEDS_GAS_AGAIN_NEXT: &str = "Read get_protection_plan again, show the user the plan it returns, and call enable_guardian_protection with the revision it shows after they approve it; anything already sent is not sent again.";

/// The refreshed plan went past what the approved plan covers. The agent's step, after a plain
/// line naming what changed.
const NEEDS_NEW_APPROVAL_NEXT: &str = "Show the user this new plan, with `plain.atMost` as the most this approval can send, and call enable_guardian_protection with the revision it shows after they approve it.";

fn new_approval_next(gap: Option<ConsentGap>) -> String {
    let what = match gap {
        Some(ConsentGap::Fees) => {
            "Network fees moved beyond what the user approved, so nothing was sent."
        }
        Some(ConsentGap::Amount) => {
            "The guardian now needs more than the funding cap the user approved, so nothing was sent."
        }
        Some(ConsentGap::Changed) | None => {
            "The funding plan changed from the one the user approved, so nothing was sent."
        }
    };
    format!("{what} {NEEDS_NEW_APPROVAL_NEXT}")
}

/// A top-up out of the Safe got no answer and was given up. The next plan may pay another way.
pub(super) const TOP_UP_UNANSWERED: &str = "The last top-up of your protection wallet was never confirmed. It can still arrive, so check that wallet's balance before you try again.";
/// The same on a new plan that pays again, from the Safe or the agent's wallet (`writes::earlier_top_up`).
const TOP_UP_MAY_ALSO_ARRIVE: &str = "The last top-up of your protection wallet was never confirmed and can still arrive. Orbit checks again right before sending. In rare cases both top-ups can still arrive; the money then stays in your protection wallet.";
/// The agent's step with either sentence on a new plan.
pub(super) const EARLIER_TOP_UP_NEXT: &str =
    "Tell the user owner_words together with this plan, before they approve it.";
/// A Safe funding step was mined and reverted.
const SAFE_STEP_REVERTED: &str =
    "The reviewed protection transaction reverted. Review the current funding plan.";
/// How the refusal begins while another enable holds the lock.
const BUSY: &str = "Another protection operation is running";
/// A stale revision names the way forward.
/// An enable of a plan in place of an open payment that doesn't name that payment.
pub(crate) const OFFER_NOT_NAMED: &str = "This would send a new payment in place of an earlier one, and the user has to see its amount and agree first. Nothing was sent. Read get_protection_plan and show the user its offer.";
/// The agent's step while a new payment is offered in place of an open one.
const OFFER_NEXT: &str = "The earlier payment can't go through at today's network fees. Show the user offer.replaces.words, the new amount and its fee. Only after they agree, call enable_guardian_protection with revision set to offer.revision and replaces set to offer.replaces.revision. Never send it without that yes.";
pub(crate) const SUPERSEDED: &str = "This protection plan was replaced by a newer one. Read get_protection_plan again and call enable_guardian_protection with the revision it shows; anything already sent is not sent again.";

/// Read an existing plan without preparing, reconciling or writing any record.
pub(crate) async fn remaining_reviewed_fee(
    ctx: &PipelineCtx,
    identity: &Identity,
    price: u128,
) -> Result<Option<U256>> {
    let Some((_, record)) = latest(ctx, identity)? else {
        return Ok(None);
    };
    let r = &record.review;
    if !matches(ctx, identity, r)
        || !["prepared", "funded", FUNDED_WATCHDOG_FAILED, "confirmed"]
            .contains(&record.status.as_str())
        || chrono::Utc::now().timestamp() > r.expires_at
        // As the send gate does (`protection_budget::enforce`), any price up to the reviewed cap stays
        // within the approved plan.
        || r.gas_bid.is_none()
        || price > r.gas_price
    {
        return Err("Protection review is stale or unresolved".into());
    }
    let Source::SafePermission {
        root, conversion, ..
    } = &r.source
    else {
        return Ok(None);
    };
    let provider = ctx
        .providers
        .get(&r.chain)
        .map_err(|_| "Funding RPC unavailable")?;
    if crate::instructions::verify::fetch_onchain_root(provider, r.module)
        .await
        .map_err(|_| "Permission root unavailable")?
        != *root
    {
        return Err("Reviewed permission root changed".into());
    }
    if record.completed_steps == 0
        && let Some(c) = conversion
    {
        ctx.quotes
            .get_fresh(&c.quote_id, &identity.safe)
            .map_err(|_| "Funding quote expired")?;
    }
    let mut fee = U256::ZERO;
    for step in r.steps.iter().skip(record.completed_steps) {
        let current = writes::protection_budget::quote_budget(
            provider,
            identity.expected_chain_id,
            crate::setup::ACTION_GAS_UNITS as u64,
            step.data_bytes as usize,
            r.gas_price,
        )
        .await?;
        fee = fee.checked_add(current).ok_or("Funding fee overflow")?;
    }
    Ok(Some(fee))
}

#[cfg(test)]
mod protection_recovery_tests {
    use super::*;
    use crate::indexer::{PendingConfirmation, store::OperationRow};

    fn limits(cap: u64, fee: u64, ceiling: u128) -> SetupLimits {
        SetupLimits {
            safe: "demo".into(),
            expected_safe: Address::repeat_byte(1),
            chain_id: 1,
            guardian: Address::repeat_byte(3),
            operator: Address::repeat_byte(4),
            cap: U256::from(cap),
            fee_budget: U256::from(fee),
            gas_ceiling: ceiling,
            native_symbol: "ETH".into(),
        }
    }
    fn plan_review(amount: u64, fee: u64, gas: u128) -> Review {
        Review {
            identity: Identity {
                safe: "demo".into(),
                expected_safe: Address::repeat_byte(1),
                expected_chain_id: 1,
            },
            module: Address::repeat_byte(2),
            chain: "mainnet".into(),
            operator: Address::repeat_byte(4),
            guardian: Address::repeat_byte(3),
            native_symbol: "ETH".into(),
            source: Source::OperatorNative {
                plan_id: B256::repeat_byte(9),
            },
            amount: U256::from(amount),
            operator_balance: U256::from(10u128.pow(18)),
            reserve: U256::ZERO,
            shortfall: U256::ZERO,
            fee: U256::from(fee),
            gas_price: gas,
            gas_bid: Some(gas / 2),
            steps: vec![],
            issued_at: 0,
            expires_at: i64::MAX,
            reason: "r".into(),
            amount_cap: None,
            steps_expire_at: None,
            replaces: None,
            guardian_balance: None,
            closable: false,
        }
    }

    /// The line names the cap AND the fee budget, both rounded up, so the total is never understated.
    #[test]
    fn the_setup_line_names_the_cap_and_the_fees() {
        let l = limits(750_000_005_250_000, 42_012_574_601_966, 2_000_000_000);
        assert_eq!(
            l.words(),
            "Orbit also turns on protection: up to 0.0008 ETH from your agent's wallet to its protection wallet, plus network fees of at most 0.0001 ETH."
        );
        // The same figure the spending plan's guardian line shows.
        assert!(
            crate::onboard::funding_plan::line_words(&crate::onboard::funding_plan::Line {
                id: "guardian:base".into(),
                kind: crate::onboard::funding_plan::Kind::Guardian,
                chain: "base".into(),
                chain_id: 8453,
                from_chain: "base".into(),
                recipient: Some(Address::repeat_byte(3)),
                endpoint: None,
                safe_address: Some(Address::repeat_byte(1)),
                amount_cap: l.cap,
                deliver_cap: None,
                fee_cap: l.fee_budget,
                reserve_kept: U256::ZERO,
                gas_ceiling: Some(U256::from(l.gas_ceiling)),
                relay_fee_cap: None,
                top_up: None,
            })
            .starts_with("Up to 0.0008 ETH to your protection wallet")
        );
        // The hash binds every limit.
        let mut other = l.clone();
        other.fee_budget += U256::from(1u8);
        assert!(l.hash().is_some());
        assert_ne!(l.hash(), other.hash());
    }

    /// A fresh plan is covered only inside every disclosed limit: never above the cap, the fee
    /// budget or the gas ceiling, never for another guardian or agent wallet.
    #[test]
    fn never_above_the_disclosed_limits() {
        let l = limits(1_000, 100, 2_000);
        assert_eq!(l.cover(&plan_review(1_000, 100, 2_000)), Ok(()));
        assert_eq!(
            l.cover(&plan_review(1_001, 100, 2_000)),
            Err(ConsentGap::Amount)
        );
        assert_eq!(
            l.cover(&plan_review(900, 101, 2_000)),
            Err(ConsentGap::Fees)
        );
        assert_eq!(
            l.cover(&plan_review(900, 100, 2_002)),
            Err(ConsentGap::Fees)
        );
        let mut other = plan_review(900, 100, 2_000);
        other.guardian = Address::repeat_byte(7);
        assert_eq!(l.cover(&other), Err(ConsentGap::Changed));
        let mut short = plan_review(900, 100, 2_000);
        short.shortfall = U256::from(1u8);
        assert_eq!(l.cover(&short), Err(ConsentGap::Changed));
    }

    /// At review time the module isn't enabled, so no protection plan can be built, yet the line and
    /// its limits are shown. An agent-only disclosure never enables; the owner's acknowledgement
    /// does, once the setup ran (the module enabled), within the limits; a changed digest or
    /// disclosure voids it.
    #[tokio::test]
    async fn the_setup_line_is_shown_before_the_module_and_enables_after() {
        let f = fixture().await;
        f.rpc.lock().unwrap().module_enabled = false;
        // Before execution no plan can be built.
        assert!(f.service.protection_plan(f.identity.clone()).await.is_err());
        let digest = B256::repeat_byte(0x61);
        let shown = f
            .service
            .disclose_protection_for_setup("demo", digest, true)
            .await
            .expect("the line is shown before the module exists");
        let words = shown["words"].as_str().unwrap();
        assert!(words.contains("plus network fees of at most"), "{words}");
        let revision: B256 = serde_json::from_value(shown["protection_revision"].clone()).unwrap();
        // An earlier review (create = false) never gets one; this one keeps its own.
        assert!(
            f.service
                .disclose_protection_for_setup("demo", B256::repeat_byte(0x62), false)
                .await
                .is_none()
        );
        // The setup runs (module enabled). Without the owner's ack: nothing.
        f.rpc.lock().unwrap().module_enabled = true;
        assert!(
            f.service
                .enable_under_disclosure("demo", digest)
                .await
                .is_none()
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
        // The owner can't acknowledge other limits or another batch.
        assert!(
            f.service
                .record_owner_protection_ack("demo", digest, B256::repeat_byte(1))
                .is_err()
        );
        assert!(
            f.service
                .record_owner_protection_ack("demo", B256::repeat_byte(0x62), revision)
                .is_err()
        );
        f.service
            .record_owner_protection_ack("demo", digest, revision)
            .unwrap();
        // Another executed digest: nothing.
        assert!(
            f.service
                .enable_under_disclosure("demo", B256::repeat_byte(0x63))
                .await
                .is_none()
        );
        // The executed, acknowledged batch: protection turns on.
        let answer = f
            .service
            .enable_under_disclosure("demo", digest)
            .await
            .expect("acted on");
        assert_eq!(answer["turned_on_by"], SETUP_APPROVAL, "{answer}");
        let (_, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        assert_ne!(record.status, "prepared", "enable ran");
        let consent = record.consent.expect("consent recorded");
        assert!(consent.approved);
        assert_eq!(consent.approved_by.as_deref(), Some(SETUP_APPROVAL));
        let disclosed: U256 = shown["cap_base_units"].as_str().unwrap().parse().unwrap();
        assert!(record.review.amount <= disclosed, "never above the cap");
        // The setup approval was used once, and recorded.
        assert!(setup_consent_used(f.dir.path(), "demo", digest));
        // A later top-up within the same limits is NOT covered by it: the
        // automatic step does nothing, and a direct use is refused.
        let mut later = f.record(
            Source::OperatorNative {
                plan_id: B256::repeat_byte(0x99),
            },
            vec![],
            "prepared",
        );
        later.review.amount = U256::from(1u8);
        f.seed(&later);
        assert!(
            f.service
                .enable_under_disclosure("demo", digest)
                .await
                .is_none()
        );
        assert!(f.service.use_setup_consent("demo", digest).is_err());
        // Its agent wording promises one time only.
        assert!(!SETUP_APPROVAL_NEXT.contains("without asking again"));
        assert!(SETUP_APPROVAL_NEXT.contains("first time only"));
        assert_eq!(preapproved_next(SETUP_APPROVAL), SETUP_APPROVAL_NEXT);
    }

    /// When protection comes on another way after the setup ran (here the guardian already has its
    /// gas, or protection is already on), the setup approval is spent, so no later top-up can use it.
    #[tokio::test]
    async fn protection_coming_on_another_way_spends_the_setup_approval() {
        for already_on in [false, true] {
            let f = fixture().await;
            f.rpc.lock().unwrap().module_enabled = false;
            let digest = B256::repeat_byte(0x91);
            let shown = f
                .service
                .disclose_protection_for_setup("demo", digest, true)
                .await
                .unwrap();
            let revision: B256 =
                serde_json::from_value(shown["protection_revision"].clone()).unwrap();
            f.service
                .record_owner_protection_ack("demo", digest, revision)
                .unwrap();
            f.rpc.lock().unwrap().module_enabled = true;
            if already_on {
                // Turned on explicitly before the setup step looked.
                f.seed(&f.record(Source::AlreadyFunded, vec![], "confirmed"));
            } else {
                // The spending plan (or anything else) funded the guardian.
                f.rpc.lock().unwrap().guardian_funded = true;
            }
            assert!(!setup_consent_used(f.dir.path(), "demo", digest));
            assert!(
                f.service
                    .enable_under_disclosure("demo", digest)
                    .await
                    .is_none()
            );
            assert!(
                setup_consent_used(f.dir.path(), "demo", digest),
                "spent (already_on = {already_on})"
            );
            assert!(f.rpc.lock().unwrap().sends.is_empty());
        }
    }

    /// Every automatic attempt ended without an answer and nothing was sent: Orbit records it, and
    /// the setup approval no longer turns anything on by itself, so the owner page shows its usual
    /// step. The record is a file, so a reload reads the same. Once a send happened under the
    /// approval (even one whose answer was lost), nothing is recorded and the page keeps showing the
    /// send.
    #[tokio::test]
    async fn attempts_that_gave_up_hand_protection_to_the_owner_only_when_nothing_was_sent() {
        async fn acknowledged(f: &Fixture, digest: B256) {
            f.rpc.lock().unwrap().module_enabled = false;
            let shown = f
                .service
                .disclose_protection_for_setup("demo", digest, true)
                .await
                .unwrap();
            let revision: B256 =
                serde_json::from_value(shown["protection_revision"].clone()).unwrap();
            f.service
                .record_owner_protection_ack("demo", digest, revision)
                .unwrap();
            f.rpc.lock().unwrap().module_enabled = true;
        }
        let f = fixture().await;
        let digest = B256::repeat_byte(0x71);
        acknowledged(&f, digest).await;
        assert!(!setup_attempts_gave_up(f.dir.path(), "demo", digest));
        assert!(f.service.record_setup_attempts_gave_up("demo", digest));
        // A reload reads the record again from its file.
        assert!(setup_attempts_gave_up(f.dir.path(), "demo", digest));
        // The approval turns nothing on by itself any more, and nothing was sent.
        assert!(
            f.service
                .enable_under_disclosure("demo", digest)
                .await
                .is_none()
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
        assert!(!setup_consent_used(f.dir.path(), "demo", digest));

        // A send happened under the approval (its answer may be lost): nothing is recorded.
        let f = fixture().await;
        let digest = B256::repeat_byte(0x72);
        acknowledged(&f, digest).await;
        f.service.use_setup_consent("demo", digest).unwrap();
        assert!(!f.service.record_setup_attempts_gave_up("demo", digest));
        assert!(!setup_attempts_gave_up(f.dir.path(), "demo", digest));
        // Without the owner's acknowledgement there is nothing to give up either.
        let f = fixture().await;
        assert!(
            !f.service
                .record_setup_attempts_gave_up("demo", B256::repeat_byte(0x73))
        );
    }

    /// A cached plan that sends gas is built again once the guardian has its gas, instead of being
    /// served until it expires.
    #[tokio::test]
    async fn a_cached_plan_is_rebuilt_once_the_guardian_has_its_gas() {
        let f = fixture().await;
        let first = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(first["route"], "operator_native", "{first}");
        // Served from the cache while the guardian still needs gas.
        let again = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(again["revision"], first["revision"]);
        // The guardian receives its gas from elsewhere.
        f.rpc.lock().unwrap().guardian_funded = true;
        let now = f.service.protection_plan(f.identity.clone()).await.unwrap();
        // Rebuilt: nothing to send. (The revision shown stays the consent's, since sending nothing is
        // within what was approved.)
        assert_eq!(now["route"], "already_funded", "{now}");
        assert_eq!(now["amountBaseUnits"], "0", "{now}");
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    /// A plan that sends nothing is never served from the cache: once the reserve rises above the
    /// guardian's balance, the next read asks for the gas instead of saying it has enough.
    #[tokio::test]
    async fn an_already_funded_plan_is_not_served_once_the_guardian_needs_gas() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = true;
        let first = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(first["route"], "already_funded", "{first}");
        // Fees rise: the guardian's balance is now below today's reserve.
        f.rpc.lock().unwrap().guardian_funded = false;
        let now = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(now["route"], "operator_native", "{now}");
        assert_ne!(now["amountBaseUnits"], "0", "{now}");
        assert_ne!(now["already_approved_by"], "nothing_to_send", "{now}");
    }

    /// Enable re-reads the guardian at send time; one that already has its gas gets nothing, and
    /// the answer says so.
    #[tokio::test]
    async fn enable_sends_nothing_to_a_guardian_that_has_its_gas() {
        let f = fixture().await;
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["route"], "operator_native", "{plan}");
        let revision: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
        f.rpc.lock().unwrap().guardian_funded = true;
        let answer = f.recover(revision).await.unwrap();
        assert!(
            f.rpc.lock().unwrap().sends.is_empty(),
            "nothing was sent: {answer}"
        );
        assert_eq!(answer["nothing_to_send"], true, "{answer}");
    }

    /// The fallback names what actually changed.
    #[test]
    fn the_fallback_names_the_real_reason() {
        assert_eq!(outside_words(ConsentGap::Fees), FEES_MOVED_WORDS);
        assert!(outside_words(ConsentGap::Amount).contains("needs more than the amount"));
        assert!(
            outside_words(ConsentGap::Changed).contains("wallet in the protection plan changed")
        );
        for w in [NEEDS_MORE_WORDS, WALLET_CHANGED_WORDS] {
            assert!(w.contains("Nothing was sent") && !w.contains('_'), "{w}");
        }
    }

    /// Gas rose past the disclosed ceiling by the time the setup ran: nothing is sent, the answer
    /// says fees moved, the owner is asked.
    #[tokio::test]
    async fn outside_the_disclosed_limits_protection_waits_for_the_owner() {
        let f = fixture().await;
        f.rpc.lock().unwrap().module_enabled = false;
        let digest = B256::repeat_byte(0x71);
        let shown = f
            .service
            .disclose_protection_for_setup("demo", digest, true)
            .await
            .unwrap();
        let revision: B256 = serde_json::from_value(shown["protection_revision"].clone()).unwrap();
        f.service
            .record_owner_protection_ack("demo", digest, revision)
            .unwrap();
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.module_enabled = true;
            rpc.gas_price *= 3;
        }
        let answer = f
            .service
            .enable_under_disclosure("demo", digest)
            .await
            .expect("answered");
        assert!(answer["turned_on_by"].is_null(), "{answer}");
        assert_eq!(answer["outside_setup_approval"], true);
        assert_eq!(answer["owner_words"], FEES_MOVED_WORDS);
        assert!(
            answer["next"]
                .as_str()
                .unwrap()
                .starts_with("Network fees moved"),
            "{answer}"
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing was sent");
    }

    /// Gas rose past the setup approval: the plan carries that approval's lower cap, yet the most
    /// it can send is said as its own amount, which is what one approval then sends.
    #[tokio::test]
    async fn the_most_shown_is_never_below_the_amount_sent() {
        use alloy::eips::Decodable2718 as _;
        let f = fixture().await;
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.root = B256::ZERO;
            rpc.module_enabled = false;
        }
        let digest = B256::repeat_byte(0x72);
        let shown = f
            .service
            .disclose_protection_for_setup("demo", digest, true)
            .await
            .unwrap();
        let ack: B256 = serde_json::from_value(shown["protection_revision"].clone()).unwrap();
        f.service
            .record_owner_protection_ack("demo", digest, ack)
            .unwrap();
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.module_enabled = true;
            rpc.gas_price *= 4;
            rpc.revert_sends = true;
        }
        let answer = f
            .service
            .enable_under_disclosure("demo", digest)
            .await
            .expect("answered");
        assert_eq!(answer["outside_setup_approval"], true, "{answer}");
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        let (_, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        let review = record.review;
        assert!(review.amount_cap.unwrap() < review.amount, "{plan}");
        assert_eq!(
            plan["plain"]["atMost"],
            json!(plain_native(review.amount, "ETH")),
            "{plan}"
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing was sent");

        let revision: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
        let sent = f.recover(revision).await.unwrap();
        let sends = f.rpc.lock().unwrap().sends.clone();
        assert_eq!(sends.len(), 1, "{sent}");
        let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
        assert_eq!(
            alloy::consensus::Transaction::value(&tx),
            review.amount,
            "{sent}"
        );
    }

    /// An acknowledgement whose disclosure changed afterwards is void.
    #[tokio::test]
    async fn a_changed_disclosure_voids_the_acknowledgement() {
        let f = fixture().await;
        let digest = B256::repeat_byte(0x81);
        let shown = f
            .service
            .disclose_protection_for_setup("demo", digest, true)
            .await
            .unwrap();
        let revision: B256 = serde_json::from_value(shown["protection_revision"].clone()).unwrap();
        f.service
            .record_owner_protection_ack("demo", digest, revision)
            .unwrap();
        let mut d = load_disclosure(f.dir.path(), "demo", digest).unwrap();
        d.limits.cap += U256::from(1u8);
        crate::perms::write_private(
            &disclosure_path(f.dir.path(), "demo", digest),
            &serde_json::to_vec(&d).unwrap(),
        )
        .unwrap();
        assert!(owner_consent(f.dir.path(), "demo", digest).is_none());
        assert!(
            f.service
                .enable_under_disclosure("demo", digest)
                .await
                .is_none()
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    /// The owner reads "0.000751 ETH", not "0.00075000000525 ETH"; rounded up, never down. The
    /// exact base units stay technical.
    #[test]
    fn protection_figures_are_plain_and_never_understated() {
        assert_eq!(
            plain_native(U256::from(750_000_005_250_000u64), "ETH"),
            "0.000751 ETH"
        );
        assert_eq!(
            plain_native(U256::from(42_012_574_601_966u64), "ETH"),
            "0.0000421 ETH"
        );
        assert_eq!(
            plain_native(U256::from(500_000_000_000_000u64), "HYPE"),
            "0.0005 HYPE"
        );
        assert_eq!(plain_native(U256::ZERO, "ETH"), "0 ETH");
    }

    /// Protection turns on without a second ask only within what the owner already approved; the
    /// operator-recovery route, a conversion, or agent gas outside the spending plan's guardian
    /// line still ask.
    #[test]
    fn protection_is_preapproved_only_within_what_the_owner_approved() {
        let never = || -> Option<bool> { panic!("not read for this route") };
        assert_eq!(
            preapproval("safe_permission", false, never),
            Some("setup_permission")
        );
        assert_eq!(
            preapproval("already_funded", false, never),
            Some("nothing_to_send")
        );
        assert_eq!(
            preapproval("operator_native", false, || Some(true)),
            Some("spending_plan")
        );
        assert_eq!(preapproval("operator_native", false, || Some(false)), None);
        assert_eq!(preapproval("operator_native", false, || None), None);
        assert_eq!(preapproval("safe_permission", true, never), None);
        assert_eq!(preapproval("operator_recovery", false, never), None);
        // Under the spending plan the plan pays, never enable.
        assert_eq!(preapproved_next("spending_plan"), PLAN_PAYS_FIRST_NEXT);
        assert!(PLAN_PAYS_FIRST_NEXT.contains("call run_funding_plan"));
        assert_eq!(preapproved_next("setup_permission"), PREAPPROVED_NEXT);
        assert_eq!(preapproved_next("nothing_to_send"), PREAPPROVED_NEXT);
    }
    use alloy::{
        consensus::transaction::Recovered,
        eips::eip2718::Encodable2718,
        network::TransactionBuilder,
        primitives::Bytes,
        rpc::types::{Transaction as RpcTransaction, TransactionRequest},
        signers::local::PrivateKeySigner,
    };
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    struct RpcState {
        root: B256,
        guardian: Address,
        guardian_funded: bool,
        chain_id: u64,
        receipts: BTreeMap<B256, Value>,
        transactions: BTreeMap<B256, Value>,
        methods: Vec<String>,
        sends: Vec<Bytes>,
        /// The chain's gas price and an exact guardian balance.
        gas_price: u128,
        /// The tip people pay on top of it; `None`: the node has no fee history.
        tip: Option<u128>,
        guardian_balance: Option<U256>,
        /// An exact balance for every other account (the agent wallet).
        operator_balance: Option<U256>,
        /// Accept a send and mine it as reverted, so an enable that reaches
        /// the transfer stops there within a second (no watchdog start).
        revert_sends: bool,
        /// Base's fee oracle: the data fee upper bound it reports (no
        /// operator fee). Read only on a Base fixture.
        l1_fee: U256,
        /// Whether the Safe reports the module enabled (false before the owner's setup batch runs).
        module_enabled: bool,
        /// Added to the gas price after every read of it.
        gas_price_step: u128,
        /// Reads of the guardian's balance so far, and a balance it holds from the given read
        /// on (counted from 1): the guardian's need changes between two reads.
        guardian_reads: usize,
        guardian_balance_from_read: Option<(usize, U256)>,
        /// Reads of the guardian's balance fail.
        guardian_unread: bool,
        /// The agent wallet's transaction count.
        nonce: u64,
        /// The same at the final block; `None`: `nonce`.
        final_nonce: Option<u64>,
        /// A receipt that appears right after the next nonce read (mined between two reads).
        receipt_after_count: Option<(B256, Value)>,
        /// The guardian holds this from the next pending nonce read on.
        guardian_gets_after_count: Option<U256>,
        /// Receipt reads fail from the next nonce read on.
        receipts_fail_after_count: bool,
        receipts_fail: bool,
        /// So many sends are refused before the network takes one.
        refuse_sends: usize,
        /// Another part of Orbit records this when the agent wallet's next number is read, right
        /// before a payment is signed.
        recorded_before_signing: Option<(Arc<Mutex<crate::indexer::IndexerStore>>, OperationRow)>,
        /// The guardian has its gas from the moment this transaction's receipt is read.
        arrives_with: Option<B256>,
        /// Every read of this method fails.
        failing: Option<&'static str>,
        /// Mine the next send at once, and then fail this one read a single time.
        mine_then_fail: Option<&'static str>,
        fail_once: Option<&'static str>,
    }
    async fn rpc(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<RpcState>>>,
        axum::Json(request): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let mut state = state.lock().unwrap();
        let method = request["method"].as_str().unwrap();
        state.methods.push(method.into());
        if state.failing == Some(method) || state.fail_once == Some(method) {
            state.fail_once = None;
            return axum::Json(json!({"jsonrpc":"2.0","id":request["id"],
                "error":{"code":-32000,"message":"unavailable"}}));
        }
        let result = match method {
            "eth_chainId" => json!(format!("0x{:x}", state.chain_id)),
            "eth_blockNumber" => json!("0x10"),
            "eth_getBlockByNumber" => {
                let asked = request["params"][0].as_str().unwrap();
                let mut block =
                    alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
                block.header.inner.number =
                    u64::from_str_radix(asked.trim_start_matches("0x"), 16).unwrap_or(0x10);
                block.header.hash = B256::repeat_byte(5);
                serde_json::to_value(block).unwrap()
            }
            "eth_getCode" => json!("0x"),
            "eth_gasPrice" => {
                let price = state.gas_price;
                state.gas_price += state.gas_price_step;
                json!(format!("0x{price:x}"))
            }
            "eth_feeHistory" if state.tip.is_some() => {
                let base = format!("0x{:x}", state.gas_price);
                json!({"oldestBlock": "0x1", "gasUsedRatio": [0.5], "baseFeePerGas": [base, base],
                    "reward": [[format!("0x{:x}", state.tip.unwrap())]]})
            }
            // Without a tip this stub has no fee history, so the going price above is the fee (the fallback).
            "eth_feeHistory" => {
                return axum::Json(json!({"jsonrpc":"2.0","id":request["id"],
                    "error":{"code":-32601,"message":"method not found"}}));
            }
            "eth_getBalance" => {
                let who: Address = request["params"][0].as_str().unwrap().parse().unwrap();
                if who == state.guardian && state.guardian_unread {
                    return axum::Json(json!({"jsonrpc":"2.0","id":request["id"],
                        "error":{"code":-32000,"message":"unavailable"}}));
                }
                if who == state.guardian {
                    state.guardian_reads += 1;
                    if let Some((from, balance)) = state.guardian_balance_from_read
                        && state.guardian_reads >= from
                    {
                        state.guardian_balance = Some(balance);
                    }
                }
                json!(format!(
                    "0x{:x}",
                    if let Some(balance) = state.guardian_balance.filter(|_| who == state.guardian)
                    {
                        balance
                    } else if who == state.guardian && !state.guardian_funded {
                        U256::ZERO
                    } else if let Some(balance) =
                        state.operator_balance.filter(|_| who != state.guardian)
                    {
                        balance
                    } else {
                        U256::from(10u128.pow(20))
                    }
                ))
            }
            "eth_call" => {
                let call = &request["params"][0];
                let input = call["input"]
                    .as_str()
                    .or_else(|| call["data"].as_str())
                    .unwrap();
                let input: Bytes = input.parse().unwrap();
                let oracle =
                    alloy::primitives::address!("420000000000000000000000000000000000000f");
                let to: Option<Address> = call["to"].as_str().and_then(|t| t.parse().ok());
                if input[..4] == alloy::primitives::keccak256("allowedInstrRoot()")[..4] {
                    json!(state.root)
                } else if to == Some(oracle) {
                    if input[..4]
                        == alloy::primitives::keccak256("getL1FeeUpperBound(uint256)")[..4]
                    {
                        json!(format!("0x{:064x}", state.l1_fee))
                    } else {
                        assert!(
                            input[..4] == alloy::primitives::keccak256("isIsthmus()")[..4],
                            "unexpected oracle call: {input}"
                        );
                        json!(format!("0x{:064x}", 0))
                    }
                } else {
                    // Only the Safe/module boolean authority probes are expected.
                    let known = ["isModuleEnabled(address)", "isGuardian(address)"];
                    assert!(
                        known
                            .iter()
                            .any(|s| input[..4] == alloy::primitives::keccak256(s)[..4]),
                        "unexpected eth_call: {input}"
                    );
                    let enabled = input[..4]
                        != alloy::primitives::keccak256("isModuleEnabled(address)")[..4]
                        || state.module_enabled;
                    json!(format!("0x{:064x}", u8::from(enabled)))
                }
            }
            "eth_getTransactionCount" => {
                if request["params"][1] == "pending"
                    && let Some((store, row)) = state.recorded_before_signing.take()
                {
                    store.lock().unwrap().record_operation(&row).unwrap();
                }
                if request["params"][1] == "pending"
                    && let Some(balance) = state.guardian_gets_after_count.take()
                {
                    state.guardian_balance = Some(balance);
                }
                if let Some((hash, mined)) = state.receipt_after_count.take() {
                    state.receipts.insert(hash, mined);
                }
                if state.receipts_fail_after_count {
                    state.receipts_fail = true;
                }
                let last = state
                    .final_nonce
                    .filter(|_| request["params"][1] == "finalized");
                json!(format!("0x{:x}", last.unwrap_or(state.nonce)))
            }
            "eth_getTransactionReceipt" if state.receipts_fail => {
                return axum::Json(json!({"jsonrpc":"2.0","id":request["id"],
                    "error":{"code":-32000,"message":"unavailable"}}));
            }
            "eth_getTransactionReceipt" => {
                let hash: B256 = request["params"][0].as_str().unwrap().parse().unwrap();
                state.guardian_funded |= state.arrives_with == Some(hash);
                state.receipts.get(&hash).cloned().unwrap_or(Value::Null)
            }
            "eth_getTransactionByHash" => {
                let hash: B256 = request["params"][0].as_str().unwrap().parse().unwrap();
                state
                    .transactions
                    .get(&hash)
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            "eth_sendRawTransaction" => {
                // Only the native fixture setup reaches this local endpoint.
                // Simulate node acceptance followed by a lost response.
                let raw: Bytes = request["params"][0].as_str().unwrap().parse().unwrap();
                state.sends.push(raw.clone());
                if state.refuse_sends > 0 {
                    state.refuse_sends -= 1;
                    return axum::Json(json!({"jsonrpc":"2.0","id":request["id"],
                        "error":{"code":-32005,"message":"Too Many Requests"}}));
                }
                let hash = alloy::primitives::keccak256(&raw);
                state
                    .transactions
                    .entry(hash)
                    .or_insert_with(|| json!({"hash": hash, "nonce": "0x7", "blockNumber": null}));
                if let Some(read) = state.mine_then_fail.take() {
                    let guardian = state.guardian;
                    state
                        .receipts
                        .insert(hash, receipt(hash, Address::ZERO, guardian));
                    state.guardian_funded = true;
                    state.fail_once = Some(read);
                    json!(hash)
                } else if state.revert_sends {
                    let guardian = state.guardian;
                    let mut mined = receipt(hash, Address::ZERO, guardian);
                    mined["status"] = json!("0x0");
                    state.receipts.insert(hash, mined);
                    json!(hash)
                } else {
                    return axum::Json(json!({"jsonrpc":"2.0","id":request["id"],
                        "error":{"code":-32000,"message":"disposable RPC lost response"}}));
                }
            }
            _ => panic!("unexpected RPC method {method}"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
    }
    struct Fixture {
        dir: tempfile::TempDir,
        service: Service,
        ctx: PipelineCtx,
        identity: Identity,
        rpc: Arc<Mutex<RpcState>>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    impl Fixture {
        fn apply_context(&self) {
            *self.service.inner.settings.write().unwrap() = self.ctx.settings.clone();
            *self.service.inner.providers.write().unwrap() = self.ctx.providers.clone();
            *self.service.inner.libraries.write().unwrap() = self.ctx.libraries.clone();
            *self.service.inner.pipeline.write().unwrap() = self.ctx.clone();
        }
        fn record(&self, source: Source, steps: Vec<Step>, status: &str) -> Record {
            let now = chrono::Utc::now().timestamp();
            Record {
                review: Review {
                    identity: self.identity.clone(),
                    module: self.ctx.cfg("demo").unwrap().module,
                    chain: "mainnet".into(),
                    operator: self.ctx.operator.unwrap(),
                    guardian: Address::repeat_byte(3),
                    native_symbol: "ETH".into(),
                    source,
                    amount: U256::from(1_000_000_000u64),
                    operator_balance: U256::from(10u128.pow(20)),
                    reserve: U256::from(10u128.pow(16)),
                    shortfall: U256::ZERO,
                    fee: U256::from(1_000_000u64),
                    gas_price: 2_000_000_000,
                    gas_bid: Some(1_000_000_000),
                    steps,
                    issued_at: now,
                    expires_at: now + 300,
                    reason: "reviewed fixture".into(),
                    amount_cap: None,
                    steps_expire_at: None,
                    replaces: None,
                    guardian_balance: None,
                    closable: false,
                },
                status: status.into(),
                message: None,
                completed_steps: 0,
                next: None,
                consent: None,
                start: None,
            }
        }
        fn seed(&self, record: &Record) -> B256 {
            let revision = id(&record.review).unwrap();
            save(self.dir.path(), revision, record).unwrap();
            crate::watchdog_config::save(
                &key(&self.ctx, &record.review.identity).unwrap(),
                &serde_json::to_vec(&revision).unwrap(),
            )
            .unwrap();
            revision
        }
        async fn recover(&self, revision: B256) -> Result<Value> {
            self.service
                .enable_protection(EnableArgs {
                    identity: self.identity.clone(),
                    revision,
                    replaces: None,
                    close_fee_max: None,
                })
                .await
        }
        /// Starts of the watchdog in this fixture answer like this instead of starting a process.
        fn starts(&self, answer: StandIn) {
            let dir = self.service.settings().state_dir();
            let mut all = STAND_IN_STARTS.lock().unwrap();
            all.retain(|(d, ..)| *d != dir);
            all.push((dir, answer, 0));
        }
        fn starts_asked(&self) -> usize {
            let dir = self.service.settings().state_dir();
            let all = STAND_IN_STARTS.lock().unwrap();
            all.iter().find(|(d, ..)| *d == dir).unwrap().2
        }
        fn step(&self, byte: u8) -> Step {
            let data = Bytes::from(vec![byte; 80]);
            let to = self.ctx.cfg("demo").unwrap().module;
            Step {
                call: CallSpec::Raw {
                    to: to.to_string(),
                    data: data.to_string(),
                    value: Some("0".into()),
                },
                to,
                value: U256::ZERO,
                data_hash: alloy::primitives::keccak256(&data),
                data_bytes: data.len() as u64,
                fee: U256::from(1_000_000u64),
            }
        }
        fn source(&self) -> Source {
            Source::SafePermission {
                root: self.rpc.lock().unwrap().root,
                action: "test.topup".into(),
                wrapped: Address::repeat_byte(8),
                amount: U256::from(1_000),
                conversion: None,
            }
        }
        fn operation(&self, revision: B256, index: usize, status: &str, hash: Option<B256>) {
            let now = chrono::Utc::now().timestamp();
            self.ctx
                .indexer
                .lock()
                .unwrap()
                .record_operation(&OperationRow {
                    id: format!("watchdog-protection:{revision}:{index}"),
                    machine: "demo".into(),
                    kind: if index == 0 { "swap" } else { "execute" }.into(),
                    status: status.into(),
                    reason_code: None,
                    reason: None,
                    remediation: None,
                    tx_hash: hash.map(|h| h.to_string()),
                    detail_json: "{}".into(),
                    created_unix: now,
                    updated_unix: now,
                })
                .unwrap();
        }
        fn pending(&self, revision: B256, index: usize, status: &str, mode: &str) {
            let now = chrono::Utc::now().timestamp();
            self.ctx
                .indexer
                .lock()
                .unwrap()
                .insert_pending(&PendingConfirmation {
                    id: format!("watchdog-protection:{revision}:{index}"),
                    machine: "demo".into(),
                    call_spec_json: "{}".into(),
                    summary_json: "{}".into(),
                    sim_json: "{}".into(),
                    reason: "policy review".into(),
                    initiator: "owner".into(),
                    created_unix: now,
                    expires_unix: now + 600,
                    status: status.into(),
                    result_json: None,
                    mode: mode.into(),
                    resolve_after: (mode == "veto_window").then_some(now + 300),
                    target: "mainnet".into(),
                })
                .unwrap();
        }
        async fn mined(&self, step: &Step, byte: u8) -> B256 {
            let envelope = TransactionRequest::default()
                .with_from(self.ctx.operator.unwrap())
                .with_to(step.to)
                .with_value(step.value)
                .with_input(Bytes::from(vec![byte; 80]))
                .with_chain_id(1)
                .with_nonce(7)
                .with_gas_limit(100_000)
                .with_gas_price(2_000_000_000)
                .build(self.ctx.wallet.as_ref().unwrap())
                .await
                .unwrap();
            let hash = alloy::primitives::keccak256(envelope.encoded_2718());
            let tx = RpcTransaction {
                inner: Recovered::new_unchecked(envelope, self.ctx.operator.unwrap()),
                block_hash: Some(B256::repeat_byte(5)),
                block_number: Some(16),
                transaction_index: Some(0),
                effective_gas_price: Some(2_000_000_000),
            };
            let mut rpc = self.rpc.lock().unwrap();
            rpc.transactions
                .insert(hash, serde_json::to_value(tx).unwrap());
            rpc.receipts
                .insert(hash, receipt(hash, self.ctx.operator.unwrap(), step.to));
            hash
        }
    }
    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let rpc_state = Arc::new(Mutex::new(RpcState {
            root: ctx.lib("demo").unwrap().root(),
            guardian: Address::repeat_byte(3),
            guardian_funded: false,
            chain_id: 1,
            receipts: BTreeMap::new(),
            transactions: BTreeMap::new(),
            methods: vec![],
            sends: vec![],
            gas_price: 1_000_000_000,
            tip: None,
            guardian_balance: None,
            operator_balance: None,
            revert_sends: false,
            l1_fee: U256::ZERO,
            module_enabled: true,
            gas_price_step: 0,
            guardian_reads: 0,
            guardian_balance_from_read: None,
            guardian_unread: false,
            nonce: 7,
            final_nonce: None,
            receipt_after_count: None,
            guardian_gets_after_count: None,
            receipts_fail_after_count: false,
            receipts_fail: false,
            refuse_sends: 0,
            recorded_before_signing: None,
            arrives_with: None,
            failing: None,
            mine_then_fail: None,
            fail_once: None,
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new()
            .route("/", axum::routing::post(rpc))
            .with_state(rpc_state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        ctx.settings
            .rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        let signer = PrivateKeySigner::random();
        ctx.operator = Some(signer.address());
        ctx.wallet = Some(signer.into());
        let cfg = ctx.settings.machines.get_mut("demo").unwrap();
        cfg.guardian_address = Some(Address::repeat_byte(3));
        cfg.operator_address = ctx.operator;
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        let identity = Identity {
            safe: "demo".into(),
            expected_safe: ctx.cfg("demo").unwrap().safe,
            expected_chain_id: 1,
        };
        let f = Fixture {
            dir,
            service,
            ctx,
            identity,
            rpc: rpc_state,
            server,
        };
        f.apply_context();
        f
    }
    fn receipt(hash: B256, from: Address, to: Address) -> Value {
        json!({"transactionHash":hash,"transactionIndex":"0x0","blockHash":B256::repeat_byte(5),
            "blockNumber":"0x10","from":from,"to":to,"cumulativeGasUsed":"0x5208","gasUsed":"0x5208",
            "contractAddress":null,"logs":[],"logsBloom":format!("0x{}","00".repeat(256)),
            "status":"0x1","effectiveGasPrice":"0x77359400","type":"0x0"})
    }

    #[tokio::test]
    async fn funding_estimate_reads_only_remaining_reviewed_steps_and_refuses_stale_plan() {
        let f = fixture().await;
        let mut record = f.record(f.source(), vec![f.step(0x11), f.step(0x22)], "prepared");
        record.completed_steps = 1;
        let revision = f.seed(&record);
        let before = serde_json::to_vec(&load(f.dir.path(), revision).unwrap()).unwrap();
        let fee = remaining_reviewed_fee(&f.ctx, &f.identity, 1_000_000_000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fee, U256::from(2_400_000_000_000_000u64));
        assert_eq!(
            before,
            serde_json::to_vec(&load(f.dir.path(), revision).unwrap()).unwrap()
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
        // Above the 1 gwei bid, up to and including the 2 gwei reviewed cap, the plan still prices; past the cap it is stale.
        for price in [1_500_000_000, 2_000_000_000] {
            assert_eq!(
                remaining_reviewed_fee(&f.ctx, &f.identity, price)
                    .await
                    .unwrap()
                    .unwrap(),
                fee
            );
        }
        assert!(
            remaining_reviewed_fee(&f.ctx, &f.identity, 2_000_000_001)
                .await
                .is_err()
        );
        assert!(
            remaining_reviewed_fee(&f.ctx, &f.identity, 3_000_000_000)
                .await
                .is_err()
        );
        record.status = "unknown".into();
        f.seed(&record);
        assert!(
            remaining_reviewed_fee(&f.ctx, &f.identity, 1_000_000_000)
                .await
                .is_err()
        );
    }

    /// After guardian funding, enabling with the approved revision re-reads the reserve and the
    /// watchdog's cycle, confirms on the original consent once a fresh cycle is observed, and never
    /// signs or sends.
    #[tokio::test]
    async fn a_funded_review_confirms_on_its_original_revision_once_the_watchdog_checks() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = true;
        let mut funded = f.record(Source::AlreadyFunded, vec![], "funded");
        funded.start = Some(Start {
            made: true,
            ..Start::default()
        });
        funded.message = Some("Guardian is funded; a fresh matching watchdog cycle remains unverified. Check protection before continuing.".into());
        let revision = f.seed(&funded);

        // No fresh cycle yet: the answer says what to do, in plain words.
        let waiting = f.recover(revision).await.unwrap();
        assert_eq!(waiting["completion_confirmed"], false, "{waiting}");
        assert_eq!(waiting["revision"], json!(revision));
        let reason = waiting["reason"].as_str().unwrap();
        assert!(reason.contains("Try again in a minute"), "{reason}");
        assert!(!reason.contains("unverified"), "{reason}");
        let next = waiting["next"].as_str().unwrap();
        assert!(next.contains("same revision"), "{next}");
        assert!(next.contains("get_protection_plan"), "{next}");

        // The watchdog reports a fresh matching cycle: the same revision
        // confirms, with nothing sent.
        let settings = f.ctx.settings.clone();
        let cfg = &settings.machines["demo"];
        let toml = crate::onboard::working_kit::render_watchdog_toml(
            &settings.rpc_urls,
            &[("demo".into(), cfg.chain.clone(), cfg.module, cfg.safe)],
            &f.dir.path().join("guardian.json"),
        )
        .into_bytes();
        crate::watchdog_config::save(
            &crate::watchdog_runtime::directory(f.dir.path()).join("watchdog.toml"),
            &toml,
        )
        .unwrap();
        let scope = crate::watchdog_settings::scope(&settings, &f.identity).unwrap();
        crate::watchdog_runtime::record(
            f.dir.path(),
            &crate::watchdog_runtime::digest(&toml),
            vec![scope],
            None,
        )
        .unwrap();
        let done = f.recover(revision).await.unwrap();
        assert_eq!(done["completion_confirmed"], true, "{done}");
        assert_eq!(done["reason"], PROTECTION_ON, "{done}");
        assert_eq!(load(f.dir.path(), revision).unwrap().status, "confirmed");
        assert!(
            done["next"]
                .as_str()
                .unwrap()
                .contains("get_onboarding_status")
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());

        // completion_confirmed is read live, not echoed from the stored outcome, and the answer says
        // why in verify_setup's words.
        std::fs::remove_file(crate::watchdog_runtime::directory(f.dir.path()).join("cycle.json"))
            .unwrap();
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["completion_confirmed"], false, "{plan}");
        assert_ne!(plan["reason"], PROTECTION_ON, "{plan}");
        assert_ne!(plan["next"], PROTECTION_ON_NEXT, "{plan}");
        assert_eq!(plan["watchdog_now"]["status"], "missing", "{plan}");
        assert!(
            plan["watchdog_now"]["detail"]
                .as_str()
                .unwrap()
                .contains("has not run"),
            "{plan}"
        );
        // lastEnable keeps the last enable outcome across plain reads.
        assert_eq!(plan["lastEnable"], "confirmed", "{plan}");
        for _ in 0..2 {
            let again = f.service.protection_plan(f.identity.clone()).await.unwrap();
            assert_eq!(again["lastEnable"], "confirmed", "{again}");
            assert_eq!(again["lastEnableRevision"], plan["lastEnableRevision"]);
        }
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    /// A funded review whose guardian needs gas again answers in plain words with a next step, and
    /// sends nothing.
    #[tokio::test]
    async fn a_guardian_that_needs_gas_again_names_the_next_step() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = false;
        let revision = f.seed(&f.record(Source::AlreadyFunded, vec![], "funded"));
        let answer = f.recover(revision).await.unwrap();
        assert_eq!(answer["lastEnable"], "refused", "{answer}");
        let reason = answer["reason"].as_str().unwrap();
        assert!(reason.contains("needs a little more gas"), "{reason}");
        assert!(!reason.contains("shortfall"), "{reason}");
        let next = answer["next"].as_str().unwrap();
        assert!(next.contains("get_protection_plan"), "{next}");
        assert!(next.contains("revision it shows"), "{next}");
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    /// A stale revision names the way forward.
    #[tokio::test]
    async fn a_superseded_revision_says_to_refresh_the_plan() {
        let f = fixture().await;
        let old = f.seed(&f.record(Source::AlreadyFunded, vec![], "funded"));
        let mut newer = f.record(Source::AlreadyFunded, vec![], "prepared");
        newer.review.amount = U256::ZERO;
        f.seed(&newer);
        let e = f.recover(old).await.unwrap_err();
        assert!(e.contains("get_protection_plan"), "{e}");
        assert!(e.contains("revision it shows"), "{e}");
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    #[tokio::test]
    async fn protection_recovery_crash_before_any_safe_or_native_attempt_refuses_without_send() {
        let f = fixture().await;
        let original = f.record(f.source(), vec![f.step(0x11)], "running");
        let revision = f.seed(&original);
        assert_eq!(f.recover(revision).await.unwrap()["lastEnable"], "refused");
        assert_eq!(load(f.dir.path(), revision).unwrap().status, "refused");
        assert!(f.rpc.lock().unwrap().methods.is_empty());
        let native = writes::guardian_funding::prepare(&f.ctx, &f.identity)
            .await
            .unwrap();
        let plan_id: B256 = serde_json::from_value(native["plan_id"].clone()).unwrap();
        let revision = f.seed(&f.record(Source::OperatorNative { plan_id }, vec![], "running"));
        assert_eq!(f.recover(revision).await.unwrap()["lastEnable"], "refused");
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    /// While the approved spending plan's guardian line is open, enable never pays the guardian
    /// from the agent's gas; it names run_funding_plan, and nothing is sent.
    #[tokio::test]
    async fn enable_leaves_a_plan_covered_guardian_to_the_spending_plan() {
        use crate::onboard::funding_plan as fp;
        let f = fixture().await;
        let native = writes::guardian_funding::prepare(&f.ctx, &f.identity)
            .await
            .unwrap();
        let plan_id: B256 = serde_json::from_value(native["plan_id"].clone()).unwrap();
        let revision = f.seed(&f.record(Source::OperatorNative { plan_id }, vec![], "prepared"));
        let token = alloy::primitives::hex::encode([0x5e; 32]);
        std::fs::write(f.dir.path().join("owner-token"), &token).unwrap();
        let key = crate::owner::derive_funding_plan_key(token.as_bytes()).to_vec();
        let line = fp::Line {
            id: "guardian:mainnet".into(),
            kind: fp::Kind::Guardian,
            chain: "mainnet".into(),
            chain_id: 1,
            from_chain: "mainnet".into(),
            recipient: Some(Address::repeat_byte(3)),
            endpoint: None,
            safe_address: Some(f.identity.expected_safe),
            amount_cap: U256::from(10u128.pow(18)),
            deliver_cap: None,
            fee_cap: U256::from(10u128.pow(16)),
            reserve_kept: U256::ZERO,
            gas_ceiling: Some(U256::from(10u64.pow(10))),
            relay_fee_cap: None,
            top_up: None,
        };
        let plan = fp::Record::new(fp::Terms::new(
            f.ctx.operator.unwrap(),
            vec![line],
            chrono::Utc::now().timestamp(),
        ))
        .unwrap();
        fp::replace(f.dir.path(), &key, &plan, |_| Ok(())).unwrap();
        f.service
            .approve_funding_plan_for_owner(plan.digest)
            .await
            .unwrap();
        // The plan read says the same as enable: the spending plan covers it (never setup_approval).
        assert!(
            f.service
                .funding_plan_guardian_line_open("mainnet", f.identity.expected_safe)
        );
        let v = serde_json::json!({"available": true, "approved": false,
            "route": "operator_native", "conversion": null, "revision": format!("{revision:#x}"),
            "amountBaseUnits": "1000", "estimatedFeeBaseUnits": "10"});
        if f.service.first_setup_complete(
            &f.identity.safe,
            &f.service.machine_cfg(&f.identity.safe).unwrap(),
        ) {
            assert_eq!(
                f.service.protection_preapproval(&f.identity, &v),
                Some("spending_plan")
            );
        }
        let err = f.recover(revision).await.unwrap_err();
        assert_eq!(err, PLAN_PAYS_GUARDIAN);
        assert!(err.contains("run_funding_plan"));
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing was sent");
        assert_eq!(load(f.dir.path(), revision).unwrap().status, "prepared");
        // One unit under three pauses: still the plan's to pay.
        let three = crate::setup::one_pause_wei(1_000_000_000) * U256::from(3u64);
        f.rpc.lock().unwrap().guardian_balance = Some(three - U256::from(1u64));
        assert_eq!(f.recover(revision).await.unwrap_err(), PLAN_PAYS_GUARDIAN);
        // Four pauses: protection starts with them. Nothing is sent, and the plan's line stays open
        // with the caps the owner approved.
        let figures = f
            .service
            .funding_plan_guardian_figures("mainnet", f.identity.expected_safe);
        f.rpc.lock().unwrap().guardian_balance = Some(three + three / U256::from(3u64));
        let answer = f.recover(revision).await.unwrap();
        assert_eq!(answer["nothing_to_send"], true, "{answer}");
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing was sent");
        assert!(
            f.service
                .funding_plan_guardian_line_open("mainnet", f.identity.expected_safe)
        );
        assert!(figures.is_some());
        assert_eq!(
            f.service
                .funding_plan_guardian_figures("mainnet", f.identity.expected_safe),
            figures
        );
    }

    #[tokio::test]
    async fn protection_recovery_native_late_receipt_recovers_original_bytes_without_resend() {
        let f = fixture().await;
        let quote = writes::guardian_funding::prepare(&f.ctx, &f.identity)
            .await
            .unwrap();
        let plan_id: B256 = serde_json::from_value(quote["plan_id"].clone()).unwrap();
        let sent = writes::guardian_funding::execute(f.ctx.clone(), plan_id, &f.identity, || true)
            .await
            .unwrap();
        let hash: B256 = serde_json::from_value(sent["transaction_hash"].clone()).unwrap();
        let revision = f.seed(&f.record(Source::OperatorNative { plan_id }, vec![], "unknown"));
        let pending = f.recover(revision).await.unwrap();
        assert_eq!(pending["lastEnable"], "pending");
        assert_eq!(pending["transactionHash"], json!(hash));
        {
            let mut rpc = f.rpc.lock().unwrap();
            assert_eq!(rpc.sends.len(), 1);
            rpc.guardian_funded = true;
            let guardian = rpc.guardian;
            rpc.receipts
                .insert(hash, receipt(hash, f.ctx.operator.unwrap(), guardian));
        }
        // The payment is there, so the same request makes the start.
        f.starts(StandIn::Starts);
        let status = f.recover(revision).await.unwrap();
        assert_eq!(f.starts_asked(), 1);
        assert_eq!(status["lastEnable"], "confirmed");
        assert_eq!(
            status["completion_confirmed"], false,
            "no watchdog cycle was created"
        );
        assert_eq!(load(f.dir.path(), revision).unwrap().status, "funded");
        // Its first check is still to come: asked again, nothing is started or sent again.
        f.recover(revision).await.unwrap();
        assert_eq!(f.starts_asked(), 1);
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1);
    }

    #[tokio::test]
    async fn protection_recovery_original_pending_id_blocks_explicit_and_veto_without_send() {
        for mode in ["explicit_approval", "veto_window"] {
            let f = fixture().await;
            let revision = f.seed(&f.record(f.source(), vec![f.step(0x11)], "running"));
            f.pending(revision, 0, "pending", mode);
            let value = f.service.protection_plan(f.identity.clone()).await.unwrap();
            assert_eq!(value["lastEnable"], "unknown");
            assert_eq!(value["revision"], json!(revision));
            assert_eq!(f.recover(revision).await.unwrap()["lastEnable"], "unknown");
            assert!(f.rpc.lock().unwrap().methods.is_empty());
        }
    }

    #[tokio::test]
    async fn protection_recovery_terminal_review_cannot_clear_hashless_unknown_or_attested_send() {
        for terminal in ["failed", "expired", "rejected", "vetoed"] {
            for status in [
                "manual_check_required",
                "send_unconfirmed",
                "receipt_unconfirmed",
                "pending",
                "executed_attested",
                "not_executed_attested",
            ] {
                let f = fixture().await;
                let revision = f.seed(&f.record(f.source(), vec![f.step(0x11)], "unknown"));
                f.pending(revision, 0, terminal, "explicit_approval");
                f.operation(revision, 0, status, None);
                assert_eq!(
                    f.recover(revision).await.unwrap()["lastEnable"],
                    "unknown",
                    "{terminal}/{status}"
                );
                assert_eq!(load(f.dir.path(), revision).unwrap().completed_steps, 0);
                assert!(f.rpc.lock().unwrap().methods.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn protection_recovery_exact_receipt_advances_original_step_without_claiming_watchdog() {
        let f = fixture().await;
        let step = f.step(0x11);
        let hash = f.mined(&step, 0x11).await;
        let mut original = f.record(f.source(), vec![step], "unknown");
        original.review.gas_bid = None; // Pre-upgrade signed operation still reconciles.
        let revision = f.seed(&original);
        f.operation(revision, 0, "receipt_unconfirmed", Some(hash));
        f.rpc.lock().unwrap().guardian_funded = true;
        f.starts(StandIn::Starts);
        let result = f.recover(revision).await.unwrap();
        assert_eq!(f.starts_asked(), 1);
        assert_eq!(result["lastEnable"], "confirmed");
        assert_eq!(result["completion_confirmed"], false);
        let stored = load(f.dir.path(), revision).unwrap();
        assert_eq!(stored.completed_steps, 1);
        assert_eq!(stored.status, "funded");
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    #[tokio::test]
    async fn protection_recovery_wrong_receipt_or_transaction_scope_never_advances() {
        for field in [
            "receipt_hash",
            "from",
            "hash",
            "to",
            "value",
            "input",
            "chain",
        ] {
            let f = fixture().await;
            let step = f.step(0x11);
            let hash = f.mined(&step, 0x11).await;
            let revision = f.seed(&f.record(f.source(), vec![step], "unknown"));
            f.operation(revision, 0, "executed", Some(hash));
            {
                let mut rpc = f.rpc.lock().unwrap();
                match field {
                    "receipt_hash" => {
                        rpc.receipts.get_mut(&hash).unwrap()["transactionHash"] =
                            json!(B256::repeat_byte(9))
                    }
                    "from" | "to" => {
                        rpc.transactions.get_mut(&hash).unwrap()[field] =
                            json!(Address::repeat_byte(9))
                    }
                    "hash" => {
                        rpc.transactions.get_mut(&hash).unwrap()[field] =
                            json!(B256::repeat_byte(9))
                    }
                    "value" => rpc.transactions.get_mut(&hash).unwrap()[field] = json!("0x1"),
                    "input" => {
                        rpc.transactions.get_mut(&hash).unwrap()[field] =
                            json!(Bytes::from(vec![0x22; 80]))
                    }
                    _ => rpc.chain_id = 8453,
                }
            }
            assert!(f.recover(revision).await.is_err(), "accepted wrong {field}");
            let stored = load(f.dir.path(), revision).unwrap();
            assert_eq!(stored.completed_steps, 0, "advanced wrong {field}");
            assert_eq!(stored.status, "unknown");
            assert!(f.rpc.lock().unwrap().sends.is_empty());
        }
    }

    #[tokio::test]
    async fn protection_recovery_partial_conversion_and_unsent_topup_replans_without_resend() {
        let f = fixture().await;
        let conversion_step = f.step(0x11);
        let hash = f.mined(&conversion_step, 0x11).await;
        let conversion = writes::guardian_conversion::Conversion {
            quote_id: "expired-conversion-quote".into(),
            input_token: Address::repeat_byte(7),
            input_amount_raw: U256::from(50),
            output_token: Address::repeat_byte(8),
            required_output_raw: U256::from(10),
            minimum_output_raw: U256::from(10),
            expected_output_raw: U256::from(10),
            expires_at: chrono::Utc::now().timestamp() - 1,
            call: conversion_step.call.clone(),
        };
        let mut source = f.source();
        if let Source::SafePermission { conversion: c, .. } = &mut source {
            *c = Some(conversion);
        }
        let mut original = f.record(source, vec![conversion_step, f.step(0x22)], "running");
        original.review.issued_at -= 600;
        original.review.expires_at -= 600;
        let revision = f.seed(&original);
        f.operation(revision, 0, "pending", Some(hash));
        assert_eq!(f.recover(revision).await.unwrap()["lastEnable"], "refused");
        let stored = load(f.dir.path(), revision).unwrap();
        assert_eq!(stored.completed_steps, 1);
        let next = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_ne!(next["revision"], json!(revision));
        assert_eq!(next["route"], "operator_native");
        assert_eq!(next["available"], true);
        let next_id: B256 = serde_json::from_value(next["revision"].clone()).unwrap();
        let fresh = load(f.dir.path(), next_id).unwrap();
        assert!(matches!(fresh.review.source, Source::OperatorNative { .. }));
        assert!(fresh.review.steps.is_empty());
        assert_eq!(fresh.status, "prepared");
        assert!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .get_operation(&format!("watchdog-protection:{revision}:1"))
                .unwrap()
                .is_none()
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty());
    }

    #[tokio::test]
    async fn protection_recovery_two_safes_share_guardian_only_after_prior_terminal() {
        for unresolved in [false, true] {
            let mut f = fixture().await;
            let mut other = f.ctx.cfg("demo").unwrap().clone();
            other.safe = Address::repeat_byte(6);
            other.module = Address::repeat_byte(7);
            f.ctx
                .settings
                .machines
                .insert("second".into(), other.clone());
            f.apply_context();
            let identity = Identity {
                safe: "second".into(),
                expected_safe: other.safe,
                expected_chain_id: 1,
            };
            assert_eq!(
                key(&f.ctx, &f.identity).unwrap(),
                key(&f.ctx, &identity).unwrap()
            );
            let revision = f.seed(&f.record(
                f.source(),
                vec![f.step(0x11)],
                if unresolved { "unknown" } else { "refused" },
            ));
            if unresolved {
                f.operation(revision, 0, "manual_check_required", None);
            }
            f.rpc.lock().unwrap().guardian_funded = true;
            let result = f.service.protection_plan(identity.clone()).await;
            if unresolved {
                assert!(result.unwrap_err().contains("Another Safe"));
                assert_eq!(latest(&f.ctx, &identity).unwrap().unwrap().0, revision);
            } else {
                let value = result.unwrap();
                assert_eq!(value["scope"]["safe"], "second");
                assert_eq!(value["scope"]["address"], json!(other.safe));
                assert_eq!(value["available"], true);
                assert_eq!(value["route"], "already_funded");
                assert_ne!(value["revision"], json!(revision));
            }
            assert!(f.rpc.lock().unwrap().sends.is_empty());
        }
    }

    /// An added configuration-only network has no instruction root on chain, so no Safe top-up
    /// permission can exist there. The guardian plan must offer the agent-wallet transfer instead
    /// of refusing with "permissions are unverified".
    #[tokio::test]
    async fn a_network_with_no_active_root_plans_guardian_gas_from_the_agent_wallet() {
        let f = fixture().await;
        f.rpc.lock().unwrap().root = B256::ZERO;
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["route"], "operator_native");
        assert_eq!(plan["available"], true);
        assert!(
            f.rpc.lock().unwrap().sends.is_empty(),
            "a plan sends nothing"
        );
    }

    /// An enable missing part of the identity names what is missing.
    #[test]
    fn an_enable_missing_an_identity_field_names_it() {
        let revision = B256::repeat_byte(7);
        let err = serde_json::from_value::<EnableArgs>(json!({
            "identity":{"safe":"demo","expected_safe":Address::repeat_byte(1)},
            "revision":revision
        }))
        .unwrap_err()
        .to_string();
        assert!(err.contains("identity.expected_chain_id"), "{err}");
        assert!(!err.contains("identity.expected_safe"), "{err}");
        let err = serde_json::from_value::<EnableArgs>(json!({
            "identity":{"expected_chain_id":1},
            "revision":revision
        }))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("identity.safe, identity.expected_safe"),
            "{err}"
        );
        let ok: EnableArgs = serde_json::from_value(json!({
            "identity":{"safe":"demo","expected_safe":Address::repeat_byte(1),"expected_chain_id":1},
            "revision":revision
        }))
        .unwrap();
        assert_eq!(ok.identity.expected_chain_id, 1);
        // Unknown fields are still refused.
        assert!(
            serde_json::from_value::<EnableArgs>(json!({
                "identity":{"safe":"demo","expected_safe":Address::repeat_byte(1),"expected_chain_id":1},
                "revision":revision,"extra":1
            }))
            .is_err()
        );
    }

    /// A mismatched identity names the argument that does not match.
    #[tokio::test]
    async fn an_enable_with_the_wrong_chain_names_expected_chain_id() {
        let f = fixture().await;
        let revision = f.seed(&f.record(f.source(), vec![f.step(0x41)], "prepared"));
        let mut identity = f.identity.clone();
        identity.expected_chain_id = 8453;
        let err = f
            .service
            .enable_protection(EnableArgs {
                identity,
                revision,
                replaces: None,
                close_fee_max: None,
            })
            .await
            .unwrap_err();
        assert!(err.contains("expected_chain_id"), "{err}");
    }

    /// Protection a person turned off, with a guardian short of gas: the first enable pays the gas once
    /// and leaves protection off, also when it is asked again. Any start would hang here and show as a
    /// failed one; prepare_watchdog, asked by name, is the only one that tries it.
    #[tokio::test]
    async fn a_first_enable_pays_the_gas_and_leaves_turned_off_protection_off() {
        let f = fixture().await;
        let marker =
            crate::watchdog_runtime::directory(&f.service.state_dir()).join("turned-off.json");
        crate::watchdog_config::save(&marker, b"{\"since\":1}").unwrap();
        let _hung = HungWatchdogForTest::new(f.service.state_dir());
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["route"], "operator_native", "{plan}");
        let revision: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
        // The transfer is accepted and its answer is lost, then it is mined.
        let sent = f.recover(revision).await.unwrap();
        assert_eq!(sent["completion_confirmed"], false, "{sent}");
        {
            let mut rpc = f.rpc.lock().unwrap();
            assert_eq!(rpc.sends.len(), 1, "{sent}");
            let hash = alloy::primitives::keccak256(&rpc.sends[0]);
            let guardian = rpc.guardian;
            rpc.guardian_funded = true;
            rpc.receipts
                .insert(hash, receipt(hash, f.ctx.operator.unwrap(), guardian));
        }
        for _ in 0..2 {
            let off = f.recover(revision).await.unwrap();
            assert_eq!(off["next"], TURNED_OFF_NEXT, "{off}");
            assert_eq!(off["watchdog_start_failed"], false, "{off}");
            assert_eq!(off["completion_confirmed"], false, "{off}");
        }
        assert!(marker.exists());
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1, "paid once");
        let args = crate::tools::PrepareWatchdogArgs {
            machine: Some(f.identity.safe.clone()),
            expected_safe: Some(f.identity.expected_safe),
            expected_chain_id: Some(f.identity.expected_chain_id),
        };
        assert!(f.service.prepare_watchdog_within(args).await.is_none());
    }

    /// A watchdog that fails to start after the guardian is funded is its own state with the start
    /// error and prepare_watchdog as the step, never the "wait a minute" of a running watchdog; a
    /// later enable tries the start again and keeps the reason.
    #[tokio::test]
    async fn a_failed_watchdog_start_is_its_own_state_not_a_wait() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = true;
        let revision = f.seed(&f.record(Source::AlreadyFunded, vec![], "prepared"));
        let answer = f.recover(revision).await.unwrap();
        let (_, stored) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        assert_eq!(stored.status, FUNDED_WATCHDOG_FAILED, "{answer}");
        assert_eq!(answer["watchdog_start_failed"], true, "{answer}");
        assert_eq!(answer["reason"], WATCHDOG_START_FAILED);
        // The agent reads lastEnable: a failed start never reads as "confirmed".
        assert_eq!(answer["lastEnable"], "watchdog_start_failed", "{answer}");
        assert_eq!(answer["completion_confirmed"], false, "{answer}");
        let next = answer["next"].as_str().unwrap();
        assert!(next.contains("prepare_watchdog"), "{next}");
        assert!(next.contains("expected_chain_id=1"), "{next}");
        assert_ne!(next, AWAITING_CYCLE_NEXT);
        // Asked again: the start is retried, and the reason is not lost.
        let again = f.recover(revision).await.unwrap();
        assert_eq!(again["watchdog_start_failed"], true, "{again}");
        assert_eq!(again["lastEnable"], "watchdog_start_failed", "{again}");
        assert_ne!(again["reason"], AWAITING_CYCLE);
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing sent");
    }

    /// A plan read after a finalize whose watchdog did not start reports that, on every read: the
    /// read prepares a fresh plan, which must not hide the failed start behind "confirmed".
    #[tokio::test]
    async fn a_plan_read_after_a_failed_watchdog_start_reports_it() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = true;
        let revision = f.seed(&f.record(Source::AlreadyFunded, vec![], "prepared"));
        let answer = f.recover(revision).await.unwrap();
        assert_eq!(answer["watchdog_start_failed"], true, "{answer}");
        for _ in 0..3 {
            let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
            assert_eq!(plan["lastEnable"], "watchdog_start_failed", "{plan}");
            assert_eq!(plan["watchdog_start_failed"], true, "{plan}");
            assert_eq!(plan["completion_confirmed"], false, "{plan}");
        }
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing sent");
    }

    /// S1: after a failed start, once the watchdog runs healthy the plan no longer says the start
    /// failed (the live state decides), and a healthy start clears the stored outcome, so the state
    /// heals without an enable and nothing is sent.
    #[tokio::test]
    async fn a_healthy_watchdog_ends_the_failed_start_flag() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = true;
        let revision = f.seed(&f.record(Source::AlreadyFunded, vec![], "prepared"));
        let answer = f.recover(revision).await.unwrap();
        assert_eq!(answer["watchdog_start_failed"], true, "{answer}");
        let settings = f.ctx.settings.clone();
        let cfg = &settings.machines["demo"];
        let toml = crate::onboard::working_kit::render_watchdog_toml(
            &settings.rpc_urls,
            &[("demo".into(), cfg.chain.clone(), cfg.module, cfg.safe)],
            &f.dir.path().join("guardian.json"),
        )
        .into_bytes();
        crate::watchdog_config::save(
            &crate::watchdog_runtime::directory(f.dir.path()).join("watchdog.toml"),
            &toml,
        )
        .unwrap();
        let scope = crate::watchdog_settings::scope(&settings, &f.identity).unwrap();
        crate::watchdog_runtime::record(
            f.dir.path(),
            &crate::watchdog_runtime::digest(&toml),
            vec![scope],
            None,
        )
        .unwrap();
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["watchdog_start_failed"], false, "{plan}");
        // prepare_watchdog's healthy start: the stored outcome becomes confirmed.
        clear_failed_start(&f.ctx, &f.identity);
        assert_eq!(
            load_last_enable(&f.ctx, &f.identity).map(|l| l.1),
            Some("confirmed".to_string())
        );
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing sent");
    }

    /// Clearing a failed start never rewrites another outcome.
    #[tokio::test]
    async fn clearing_a_failed_start_leaves_other_outcomes_alone() {
        let f = fixture().await;
        save_last_enable(&f.ctx, &f.identity, (B256::repeat_byte(7), "refused")).unwrap();
        clear_failed_start(&f.ctx, &f.identity);
        assert_eq!(
            load_last_enable(&f.ctx, &f.identity),
            Some((B256::repeat_byte(7), "refused".to_string()))
        );
    }

    /// A watchdog that stops answering (as under SIGSTOP) no longer holds enable open: past the limit
    /// enable returns the typed "not answering" state, and asking again while it still hangs gives
    /// the same answer without sending the funding again.
    #[tokio::test]
    async fn a_watchdog_that_never_answers_times_out_and_a_retry_sends_nothing_again() {
        let f = fixture().await;
        let quote = writes::guardian_funding::prepare(&f.ctx, &f.identity)
            .await
            .unwrap();
        let plan_id: B256 = serde_json::from_value(quote["plan_id"].clone()).unwrap();
        let sent = writes::guardian_funding::execute(f.ctx.clone(), plan_id, &f.identity, || true)
            .await
            .unwrap();
        let hash: B256 = serde_json::from_value(sent["transaction_hash"].clone()).unwrap();
        let revision = f.seed(&f.record(Source::OperatorNative { plan_id }, vec![], "unknown"));
        assert_eq!(f.recover(revision).await.unwrap()["lastEnable"], "pending");
        {
            let mut rpc = f.rpc.lock().unwrap();
            assert_eq!(rpc.sends.len(), 1);
            rpc.guardian_funded = true;
            let guardian = rpc.guardian;
            rpc.receipts
                .insert(hash, receipt(hash, f.ctx.operator.unwrap(), guardian));
        }
        // Funded, and its start gets no answer.
        let _hung = HungWatchdogForTest::new(f.service.state_dir());
        let first = f.recover(revision).await.unwrap();
        assert_eq!(first["watchdog_not_answering"], true, "{first}");
        let (_, stored) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        assert_eq!(stored.status, FUNDED_WATCHDOG_FAILED);
        // Turned off by a person meanwhile: enable says so, starts nothing and sends nothing.
        let marker =
            crate::watchdog_runtime::directory(&f.service.state_dir()).join("turned-off.json");
        crate::watchdog_config::save(&marker, b"{\"since\":1}").unwrap();
        let off = f.recover(revision).await.unwrap();
        assert_eq!(off["next"], TURNED_OFF_NEXT, "{off}");
        assert_eq!(off["completion_confirmed"], false, "{off}");
        assert_eq!(off["watchdog_start_failed"], false, "{off}");
        assert!(marker.exists());
        assert_eq!(f.rpc.lock().unwrap().sends.len(), 1, "never sent twice");
        std::fs::remove_file(&marker).unwrap();
        save(f.dir.path(), revision, &stored).unwrap();
        let bound = WATCHDOG_START_WITHIN * 20;
        for attempt in 0..2 {
            let answer = tokio::time::timeout(bound, f.recover(revision))
                .await
                .expect("enable must not wait on a watchdog that never answers")
                .unwrap();
            let (_, stored) = latest(&f.ctx, &f.identity).unwrap().unwrap();
            assert_eq!(stored.status, FUNDED_WATCHDOG_FAILED, "{attempt}: {answer}");
            assert_eq!(answer["watchdog_start_failed"], true, "{attempt}: {answer}");
            assert_eq!(
                answer["watchdog_not_answering"], true,
                "{attempt}: {answer}"
            );
            assert_eq!(answer["reason"], WATCHDOG_NOT_ANSWERING, "{attempt}");
            assert_eq!(
                answer["lastEnable"], WATCHDOG_START_FAILED_OUTCOME,
                "{attempt}: {answer}"
            );
            let next = answer["next"].as_str().unwrap();
            assert!(next.contains("not answering"), "{next}");
            assert!(next.contains("prepare_watchdog"), "{next}");
            assert_eq!(f.rpc.lock().unwrap().sends.len(), 1, "never sent twice");
        }
    }

    /// The same limit holds on the first enable of an already funded guardian, which sends nothing.
    #[tokio::test]
    async fn a_hung_watchdog_on_first_enable_times_out_without_sending() {
        let f = fixture().await;
        f.rpc.lock().unwrap().guardian_funded = true;
        let revision = f.seed(&f.record(Source::AlreadyFunded, vec![], "prepared"));
        let _hung = HungWatchdogForTest::new(f.service.state_dir());
        let answer = tokio::time::timeout(WATCHDOG_START_WITHIN * 20, f.recover(revision))
            .await
            .expect("enable must not wait on a watchdog that never answers")
            .unwrap();
        assert_eq!(answer["watchdog_not_answering"], true, "{answer}");
        assert_eq!(answer["reason"], WATCHDOG_NOT_ANSWERING, "{answer}");
        let (_, stored) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        assert_eq!(stored.status, FUNDED_WATCHDOG_FAILED);
        // Asked again while it still hangs: the same typed answer, again within the limit.
        let again = tokio::time::timeout(WATCHDOG_START_WITHIN * 20, f.recover(revision))
            .await
            .expect("a retry must not wait on it either")
            .unwrap();
        assert_eq!(again["watchdog_not_answering"], true, "{again}");
        drop(_hung);
        // Answering again (here with a start error): the plain failed state, not "not answering".
        let after = f.recover(revision).await.unwrap();
        assert_eq!(after["watchdog_not_answering"], false, "{after}");
        assert_eq!(after["reason"], WATCHDOG_START_FAILED, "{after}");
        assert!(f.rpc.lock().unwrap().sends.is_empty(), "nothing sent");
    }

    fn plan_files(f: &Fixture) -> usize {
        std::fs::read_dir(dir(f.dir.path()))
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count()
    }

    /// A status poll that asks for the same plan again and again writes one record: an identical
    /// quote is the same plan.
    #[tokio::test]
    async fn the_same_quote_asked_again_writes_no_new_plan() {
        let f = fixture().await;
        f.rpc.lock().unwrap().root = B256::ZERO;
        // A funded guardian: every read builds the "nothing to send" plan.
        f.rpc.lock().unwrap().guardian_funded = true;
        let first = f.service.protection_plan(f.identity.clone()).await.unwrap();
        let again = f.service.protection_plan(f.identity.clone()).await.unwrap();
        let third = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(first["revision"], again["revision"]);
        assert_eq!(first["revision"], third["revision"]);
        assert_eq!(first["route"], "already_funded");
        assert_eq!(plan_files(&f), 1);
    }

    /// The same quote asked again in a later second carries the first plan's own consent; it is
    /// still that plan, so the repeated poll above can't depend on the clock.
    #[tokio::test]
    async fn the_same_quote_a_second_later_writes_no_new_plan() {
        let f = fixture().await;
        f.rpc.lock().unwrap().root = B256::ZERO;
        f.rpc.lock().unwrap().guardian_funded = true;
        f.service.protection_plan(f.identity.clone()).await.unwrap();
        let (revision, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        assert!(record.consent.is_none());
        let mut later = record.review.clone();
        later.issued_at += 1;
        later.expires_at += 1;
        let anchor = carried_anchor(&f.ctx, &f.identity, &record);
        let (same, _) = store(&f.ctx, &f.identity, later, anchor).unwrap();
        assert_eq!(same, revision);
        assert_eq!(plan_files(&f), 1);
    }

    /// Plans that never ran and whose quote expired are removed when a new one is saved; the
    /// current one, its approval and history stay.
    #[tokio::test]
    async fn expired_unsent_plans_are_pruned_and_history_kept() {
        let f = fixture().await;
        let state = f.dir.path();
        let mut stale = f.record(f.source(), vec![f.step(0x31)], "prepared");
        stale.review.issued_at -= 900;
        stale.review.expires_at -= 900;
        let stale_id = id(&stale.review).unwrap();
        save(state, stale_id, &stale).unwrap();
        let mut ran = f.record(f.source(), vec![f.step(0x32)], "confirmed");
        ran.review.expires_at -= 900;
        let ran_id = id(&ran.review).unwrap();
        save(state, ran_id, &ran).unwrap();
        let fresh = f.record(f.source(), vec![f.step(0x33)], "prepared");
        let (current, _) = store(&f.ctx, &f.identity, fresh.review, None).unwrap();
        assert!(
            !path(state, stale_id).exists(),
            "expired unsent plan removed"
        );
        assert!(path(state, ran_id).exists(), "a plan that ran is history");
        assert!(path(state, current).exists());
        // An enable naming a removed plan is told it was replaced.
        let err = f.recover(stale_id).await.unwrap_err();
        assert_eq!(err, SUPERSEDED);
    }

    // Consent-refresh tests: `protection_tools/protection_recovery_tests/consent_tests.rs`.
    mod consent_tests;
    // Refusal codes and the pending transfer: `protection_tools/protection_recovery_tests/refusal_tests.rs`.
    mod refusal_tests;
    // A send that holds its wallet's nonce, and how each kind settles:
    // `protection_tools/protection_recovery_tests/slot_settle_tests.rs`.
    mod slot_settle_tests;
    // The start after the payment, whoever sees it arrive:
    // `protection_tools/protection_recovery_tests/start_tests.rs`.
    // An earlier top-up that may still arrive, and the setup approval:
    // `protection_tools/protection_recovery_tests/top_up_tests.rs`.
    // A new approved payment in place of an open one:
    // `protection_tools/protection_recovery_tests/in_place_tests.rs`.
    // Started while the payment is still open, and closing it:
    // `protection_tools/protection_recovery_tests/payment_open_tests.rs`.
}

#[cfg(test)]
mod after_setup_retry_tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    const NO_WAIT: [Duration; 3] = [Duration::ZERO; 3];

    /// A read that failed (no answer) is tried again, and the step finishes once it answers.
    #[tokio::test]
    async fn a_failed_read_is_tried_again_until_protection_answers() {
        let tries = Cell::new(0);
        let answer = retry_while_open(
            &NO_WAIT,
            || {
                tries.set(tries.get() + 1);
                let n = tries.get();
                async move { (n == 3).then(|| json!({"turned_on_by": SETUP_APPROVAL})) }
            },
            || true,
        )
        .await;
        assert_eq!(tries.get(), 3);
        assert_eq!(answer.unwrap()["turned_on_by"], json!(SETUP_APPROVAL));
    }

    /// The transaction went out but its answer was lost: that attempt answers (with the reason), so
    /// it is never tried again. A later attempt (a restart) finds the send recorded as `unknown`,
    /// which counts as under way: the setup approval is spent and nothing is sent.
    #[tokio::test]
    async fn a_send_whose_answer_was_lost_is_never_sent_again() {
        let tries = Cell::new(0);
        let answer = retry_while_open(
            &NO_WAIT,
            || {
                tries.set(tries.get() + 1);
                async {
                    Some(json!({"turned_on_by": null, "reason": "no answer from the network"}))
                }
            },
            || true,
        )
        .await;
        assert_eq!(tries.get(), 1);
        assert!(answer.is_some());
        for status in [
            "unknown",
            "running",
            "funded",
            FUNDED_WATCHDOG_FAILED,
            "confirmed",
        ] {
            assert!(protection_under_way(false, status), "{status}");
        }
        assert!(protection_under_way(true, "planned"));
        assert!(!protection_under_way(false, "planned"));
        assert!(!protection_under_way(false, "needs_funding"));
    }

    /// Retries are bounded, and stop as soon as the one-time consent is used or gone.
    #[tokio::test]
    async fn retries_are_bounded_and_stop_once_the_consent_is_used() {
        let tries = Cell::new(0);
        let attempt = || {
            tries.set(tries.get() + 1);
            async { None }
        };
        assert!(retry_while_open(&NO_WAIT, attempt, || true).await.is_none());
        assert_eq!(tries.get(), 1 + NO_WAIT.len());

        tries.set(0);
        let attempt = || {
            tries.set(tries.get() + 1);
            async { None }
        };
        assert!(
            retry_while_open(&NO_WAIT, attempt, || false)
                .await
                .is_none()
        );
        assert_eq!(tries.get(), 1);
        assert_eq!(AFTER_SETUP_RETRY_PAUSES.len(), 3);
    }
}

/// Every caller of the watchdog start is bounded: with a start that never answers (stopped or hung
/// watchdog) each answers within the limit, normally, and keeps what it already did. Each test
/// hangs (fails on the outer limit) if its caller goes back to the unbounded start.
#[cfg(test)]
mod bounded_start_callers_tests {
    use super::*;

    fn args() -> super::super::PrepareWatchdogArgs {
        super::super::PrepareWatchdogArgs {
            machine: Some("demo".into()),
            expected_safe: Some(alloy::primitives::Address::repeat_byte(1)),
            expected_chain_id: Some(1),
        }
    }

    fn text_json(result: &rmcp::model::CallToolResult) -> serde_json::Value {
        first_json(result).expect("a JSON answer")
    }

    async fn within<F: std::future::Future>(f: F) -> F::Output {
        tokio::time::timeout(WATCHDOG_START_WITHIN * 20, f)
            .await
            .expect("the caller must answer within the limit")
    }

    /// fund_guardian with the guardian's gas already sufficient (nothing sent): not_answering.
    #[tokio::test]
    async fn fund_guardian_with_gas_already_there_answers_not_answering() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let _hang = HungWatchdogForTest::new(service.state_dir());
        let answer = within(service.prepare_watchdog_or_not_answering(args()))
            .await
            .expect("a normal answer");
        let value = text_json(&answer);
        assert_eq!(value["status"], "not_answering", "{value}");
        assert_eq!(value["next_action"]["args"]["safe"], "demo", "{value}");
    }

    /// The hang hook reaches the start on any worker thread: under a multi-thread runtime the
    /// bounded start still sees the hang and answers not_answering.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_hung_start_is_seen_under_a_multi_thread_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let _hang = HungWatchdogForTest::new(service.state_dir());
        let answer = within(service.prepare_watchdog_or_not_answering(args()))
            .await
            .expect("a normal answer");
        let value = text_json(&answer);
        assert_eq!(value["status"], "not_answering", "{value}");
        assert_eq!(value["watchdog_not_answering"], true, "{value}");
    }

    /// Protection a person turned off stays off through every step that would start it along the way.
    /// The start hangs here, so an answer other than `turned_off` means one was tried.
    #[tokio::test]
    async fn steps_that_start_protection_along_the_way_leave_it_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let state = service.state_dir();
        let marker = crate::watchdog_runtime::directory(&state).join("turned-off.json");
        crate::watchdog_config::save(&marker, b"{\"since\":1}").unwrap();
        let _hang = HungWatchdogForTest::new(state);
        let enough = text_json(&service.start_watchdog_along(args()).await.unwrap());
        let funded = service.watchdog_after_funding(args()).await;
        let setup = service.scoped_run_protection(args()).await;
        for value in [enough, funded, setup] {
            assert_eq!(value["status"], "turned_off", "{value}");
            assert_eq!(value["next_action"]["tool"], "prepare_watchdog", "{value}");
        }
        assert!(marker.exists());
        // Asked for by name, it is tried.
        let asked = text_json(
            &service
                .prepare_watchdog_or_not_answering(args())
                .await
                .unwrap(),
        );
        assert_eq!(asked["status"], "not_answering", "{asked}");
    }

    /// fund_guardian after a top-up: the watchdog part says not_answering, so the answer that
    /// carries the top-up's outcome is still given.
    #[tokio::test]
    async fn fund_guardian_after_a_top_up_keeps_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let _hang = HungWatchdogForTest::new(service.state_dir());
        let value = within(service.watchdog_after_funding(args())).await;
        assert_eq!(value["status"], "not_answering", "{value}");
        assert_eq!(value["watchdog_not_answering"], true, "{value}");
    }

    /// A scoped setup run: its protection part says not_answering with the step to start it, and
    /// the run's answer is still given.
    #[tokio::test]
    async fn scoped_setup_run_keeps_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let _hang = HungWatchdogForTest::new(service.state_dir());
        let value = within(service.scoped_run_protection(args())).await;
        assert_eq!(value["status"], "not_answering", "{value}");
        assert_eq!(value["next_action"]["tool"], "prepare_watchdog", "{value}");
        assert_ne!(value["status"], "healthy");
    }
}
