//! Every owner-signature check reads the Safe's owners through
//! here. The live set must equal the recorded one ([`crate::onboard::owner_pin`])
//! and the signature is then checked against the RECORDED set, never against
//! whatever the connection answered.
//!
//! Records are written only from Orbit's compiled-in reference connections
//! ([`crate::onboard::reference_rpc`]); `ctx.providers`, which the agent can
//! repoint, is never the source of a record:
//!
//! - **First record, automatic.** When a Safe has none, two reference
//!   connections that agree record it, with no owner step.
//! - **First record, signed.** Where the network has a single reference
//!   connection, the owner page asks one of the wallets it reports to sign.
//! - **Replacement, signed.** After the owner changed who controls the Safe,
//!   the owner page asks a wallet in the CURRENT record to sign the new set.

use alloy::primitives::Address;

use crate::{
    onboard::{
        owner_pin::{self, OwnerPin, PinSource, PinVerdict},
        reference_rpc,
    },
    pipeline::PipelineCtx,
};

/// Why the owners of a governed Safe cannot be used to check a signature.
#[derive(Debug)]
pub(crate) enum PinRefusal {
    /// This computer does not run the Safe.
    NotRunHere,
    /// No trusted record, a record that disagrees with the chain, or a record
    /// that cannot be read. Never the signature's fault.
    Untrusted(PinVerdict),
    /// The chain could not be read in time. Retryable.
    Unreadable,
}

impl PinRefusal {
    /// The refusal body, keyed by the route's own result field.
    pub(crate) fn body(&self, safe_name: &str, result_key: &str) -> serde_json::Value {
        let mut v = self.fields(safe_name);
        v[result_key] = serde_json::json!(false);
        v
    }

    /// The refusal's own fields, without a result key.
    pub(crate) fn fields(&self, safe_name: &str) -> serde_json::Value {
        let (error, retryable, explanation) = match self {
            PinRefusal::NotRunHere => (
                "safe_not_run_here",
                false,
                format!(
                    "This computer does not run {safe_name}, so its approval keys cannot be checked here."
                ),
            ),
            PinRefusal::Untrusted(v) => (
                v.code(),
                matches!(
                    v,
                    PinVerdict::NotRecorded | PinVerdict::NotRecordedUnconfirmed
                ),
                v.sentence(safe_name),
            ),
            PinRefusal::Unreadable => (
                "owners_unreadable",
                true,
                format!(
                    "Orbit could not read who controls {safe_name} right now. Please try again in a moment."
                ),
            ),
        };
        serde_json::json!({
            "error": error,
            "retryable": retryable,
            "explanation": explanation,
        })
    }
}

struct Located {
    chain: String,
    chain_id: u64,
    safe: Address,
    qs_key: String,
}

fn locate(ctx: &PipelineCtx, name: &str) -> Option<Located> {
    let cfg = ctx
        .settings
        .machines
        .get(name)
        .filter(|c| !c.safe.is_zero())?;
    Some(Located {
        chain: cfg.chain.clone(),
        chain_id: crate::chain::chain_id_for(&cfg.chain)?,
        safe: cfg.safe,
        qs_key: owner_pin::quick_setup_chain_key(&cfg.chain),
    })
}

/// A first record from two reference connections that agree. `None` when
/// they could not (too few answered, or they disagreed).
async fn first_record_from_references(ctx: &PipelineCtx, at: &Located) -> Option<OwnerPin> {
    let (owners, threshold) = reference_rpc::agreed_owner_set(&at.chain, at.safe, 2)
        .await
        .ok()?;
    let pin = OwnerPin::new(
        at.chain_id,
        at.safe,
        &owners,
        threshold,
        PinSource::Reference,
    )
    .ok()?;
    owner_pin::save_first(&ctx.settings.state_dir(), &at.qs_key, &pin).ok()?;
    Some(pin)
}

/// Whether taking a wallet out of Orbit can work at all: once limits exist or existed, that step
/// refuses, so nothing should point to it. The read-only build doesn't have it.
fn way_out_is_open(ctx: &PipelineCtx) -> bool {
    cfg!(feature = "write") && crate::tools::setup_approval_tools::never_governed(ctx)
}

/// Whether `name` is a connected wallet Orbit can't confirm as the user's, or one without a module,
/// that can still be taken out. With no record of a wallet's owners the cause is often a reading of
/// the user's own wallet that failed, so any other wallet isn't one.
fn can_be_taken_out(ctx: &PipelineCtx, name: &str) -> bool {
    ctx.settings.machines.get(name).is_some_and(|cfg| {
        crate::onboard::connected_safe::mark_stands(&ctx.settings, cfg)
            || (cfg.module.is_zero()
                && crate::onboard::connected_safe::set_up_here(&ctx.settings, name, cfg)
                    == Ok(false))
    }) && way_out_is_open(ctx)
}

/// The refusal `words` for a signer who doesn't control `name`, with the way out when this install
/// never set that wallet up.
pub(crate) fn with_way_out(ctx: &PipelineCtx, name: &str, words: String) -> String {
    let never_set_up = ctx.settings.machines.get(name).is_some_and(|cfg| {
        crate::onboard::connected_safe::set_up_here(&ctx.settings, name, cfg) == Ok(false)
    });
    if never_set_up && way_out_is_open(ctx) {
        format!("{words} {}", owner_pin::way_out(name))
    } else {
        words
    }
}

fn not_recorded(ctx: &PipelineCtx, name: &str) -> PinVerdict {
    if can_be_taken_out(ctx, name) {
        PinVerdict::NotRecordedUnconfirmed
    } else {
        PinVerdict::NotRecorded
    }
}

/// The recorded owners of `name`, after the live chain agreed with the
/// record. With no record yet, one is taken from agreeing reference
/// connections first; failing that, refuse before touching the network.
pub(crate) async fn pinned_owners(
    ctx: &PipelineCtx,
    name: &str,
    bound: std::time::Duration,
) -> Result<Vec<Address>, PinRefusal> {
    if !ctx.settings.machines.contains_key(name) {
        return Err(PinRefusal::NotRunHere);
    }
    let at = locate(ctx, name).ok_or(PinRefusal::Untrusted(PinVerdict::Unreadable(
        "Orbit does not know this Safe's network".into(),
    )))?;
    let mut pin = owner_pin::trusted(&ctx.settings.state_dir(), &at.qs_key, at.chain_id, at.safe);
    if matches!(pin, Ok(None)) {
        pin = Ok(
            tokio::time::timeout(bound, first_record_from_references(ctx, &at))
                .await
                .ok()
                .flatten(),
        );
    }
    match &pin {
        Ok(None) => return Err(PinRefusal::Untrusted(not_recorded(ctx, name))),
        Err(why) => return Err(PinRefusal::Untrusted(PinVerdict::Unreadable(why.clone()))),
        Ok(Some(_)) => {}
    }
    let provider = ctx
        .providers
        .get(&at.chain)
        .map_err(|_| PinRefusal::Unreadable)?;
    let (live, threshold) =
        read_live_within(bound, || owner_pin::read_live(provider, at.safe)).await?;
    owner_pin::judge(pin, &live, threshold).map_err(PinRefusal::Untrusted)
}

/// The live owner read, asked once more when the first read fails or hangs, all inside `bound`:
/// a single dropped or busy answer never turns a good signature away. The first read gets half the
/// bound, the second what is left. Only the READ is asked again; what it answers is judged once,
/// by the caller, so an owner set that disagrees with the record is refused without a second ask.
pub(crate) async fn read_live_within<F, Fut>(
    bound: std::time::Duration,
    mut read: F,
) -> Result<(Vec<Address>, u64), PinRefusal>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(Vec<Address>, u64), String>>,
{
    let deadline = tokio::time::Instant::now() + bound;
    if let Ok(Ok(live)) = tokio::time::timeout(bound / 2, read()).await {
        return Ok(live);
    }
    // A short pause first, so a busy endpoint isn't asked again in the same instant.
    let pause = std::time::Duration::from_millis(250);
    if deadline.saturating_duration_since(tokio::time::Instant::now()) > pause {
        tokio::time::sleep(pause).await;
    }
    match tokio::time::timeout_at(deadline, read()).await {
        Ok(Ok(live)) => Ok(live),
        _ => Err(PinRefusal::Unreadable),
    }
}

/// The recorded owners AND threshold of the configured Safe
/// `cfg`, after the live chain agreed with the record. For owner checks that
/// hold a `MachineConfig` rather than its name.
pub(crate) async fn recorded_set_for(
    ctx: &PipelineCtx,
    cfg: &crate::settings::MachineConfig,
) -> Result<(Vec<Address>, u64), PinRefusal> {
    let name = ctx
        .settings
        .machines
        .iter()
        .find(|(_, c)| c.safe == cfg.safe && c.chain == cfg.chain)
        .map(|(n, _)| n.clone())
        .ok_or(PinRefusal::NotRunHere)?;
    recorded_set(ctx, &name).await
}

/// [`recorded_set_for`] by the Safe's name.
pub(crate) async fn recorded_set(
    ctx: &PipelineCtx,
    name: &str,
) -> Result<(Vec<Address>, u64), PinRefusal> {
    let owners = pinned_owners(
        ctx,
        name,
        std::time::Duration::from_secs(super::OWNER_READ_TIMEOUT_S),
    )
    .await?;
    let at = locate(ctx, name).ok_or(PinRefusal::NotRunHere)?;
    let threshold = owner_pin::trusted(&ctx.settings.state_dir(), &at.qs_key, at.chain_id, at.safe)
        .ok()
        .flatten()
        .map(|p| p.threshold)
        .ok_or(PinRefusal::Untrusted(PinVerdict::NotRecorded))?;
    Ok((owners, threshold))
}

/// What the owner page shows next to the wallets that control a Safe.
pub(crate) fn confirmation_status(
    ctx: &PipelineCtx,
    name: &str,
    live: Option<(&[Address], u64)>,
) -> &'static str {
    let (Some(at), Some((owners, threshold))) = (locate(ctx, name), live) else {
        return "unknown";
    };
    // A record taken from the network says who controls the Safe, not that the user does.
    if crate::onboard::connected_safe::not_confirmed(&ctx.settings, name) {
        return "unknown";
    }
    let pin = owner_pin::trusted(&ctx.settings.state_dir(), &at.qs_key, at.chain_id, at.safe);
    match owner_pin::judge(pin, owners, threshold) {
        Ok(_) => "confirmed",
        Err(_) => "needs_confirmation",
    }
}

/// The body of the owner page's "Confirm these approval keys" press.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmRequest {
    /// The wallets the page showed, so the record is exactly what the owner saw.
    pub owners: Vec<Address>,
    /// The approvals needed the page showed.
    pub threshold: u64,
    /// The signature over `message_to_sign`, once the page asked for it.
    #[serde(default)]
    pub signature: Option<String>,
    /// For a wallet that is itself a contract (EIP-1271). Must be in the
    /// record being replaced; checked on a reference connection.
    #[serde(default)]
    pub signer_address: Option<Address>,
    /// Wallets whose signature never counts here (the keys Orbit holds
    /// on this computer). Set by the chat path only; never read from a body.
    #[serde(skip)]
    pub refused_signers: Option<crate::held_addresses::HeldAddresses>,
}

/// How a confirmation answers when it cannot complete.
#[derive(Debug)]
pub(crate) enum ConfirmOutcome {
    /// Recorded.
    Done(serde_json::Value),
    /// The page must ask the owner's wallet to sign this exact message.
    SignatureRequired(serde_json::Value),
    /// Refused, with a plain sentence.
    Refused(String),
}

/// Record the wallets the owner confirmed on the owner page. The set must be
/// what the reference connections report now; the configured connection is
/// never asked. A replacement (or a first record on a network with a single
/// reference connection) also needs a signature from a wallet on record (or,
/// for the first record, one the reference reports).
pub(crate) async fn confirm_from_owner_page(
    ctx: &PipelineCtx,
    name: &str,
    shown: &ConfirmRequest,
) -> ConfirmOutcome {
    use ConfirmOutcome::*;
    let Some(at) = locate(ctx, name) else {
        return Refused("Select a configured wallet".into());
    };
    let state_dir = ctx.settings.state_dir();
    // An unreadable record is never a dead end here. It is treated
    // as no record, so the owner can replace it with the references' answer
    // and a signature, exactly as for a first record.
    let unreadable = owner_pin::load(&state_dir, at.chain_id, at.safe).is_err();
    let current = owner_pin::replaceable(&state_dir, &at.qs_key, at.chain_id, at.safe);
    let seen = match OwnerPin::new(
        at.chain_id,
        at.safe,
        &shown.owners,
        shown.threshold,
        PinSource::OwnerPage,
    ) {
        Ok(p) => p,
        Err(e) => return Refused(e),
    };
    if current.as_ref() == Some(&seen)
        || current
            .as_ref()
            .is_some_and(|c| c.matches(&seen.owners, seen.threshold))
    {
        return Done(serde_json::json!({"confirmed": true, "unchanged": true}));
    }
    // Two agreeing references prove a first record by themselves.
    let agreed_two = reference_rpc::agreed_owner_set(&at.chain, at.safe, 2)
        .await
        .ok();
    let reference = match agreed_two.clone() {
        Some(r) => r,
        None => match reference_rpc::agreed_owner_set(&at.chain, at.safe, 1).await {
            Ok(r) => r,
            Err(e) => return Refused(e),
        },
    };
    if !seen.matches(&reference.0, reference.1) {
        return Refused(
            "The approval keys on this page are not what Orbit's reference connections show for your \
             wallet right now. Refresh and check them again."
                .into(),
        );
    }
    if current.is_none() && agreed_two.is_some() && !unreadable {
        let mut first = seen.clone();
        first.source = PinSource::Reference;
        return match owner_pin::save_first(&state_dir, &at.qs_key, &first) {
            Ok(()) => {
                audit(ctx, name, &at, &first, None);
                Done(serde_json::json!({"confirmed": true}))
            }
            Err(e) => Refused(e),
        };
    }
    // A signature is needed: from a wallet on record (replacement), or from
    // one the single reference reports (first record).
    let message = owner_pin::replace_message(
        at.chain_id,
        at.safe,
        &seen.owners,
        seen.threshold,
        current.as_ref(),
    );
    let Some(sig_hex) = shown.signature.as_deref().filter(|s| !s.is_empty()) else {
        return SignatureRequired(serde_json::json!({
            "confirmed": false,
            "signature_required": true,
            "message_to_sign": message,
            "explanation": "Sign once with an approval key that controls your wallet to confirm these approval keys.",
        }));
    };
    let Ok(sig) = alloy::primitives::hex::decode(sig_hex.trim_start_matches("0x")) else {
        return Refused("The signature could not be read".into());
    };
    let signers: Vec<Address> = match &current {
        Some(c) => c.owners.clone(),
        None => seen.owners.clone(),
    };
    // The first reference that answers (not just the first
    // listed); a reference that cannot answer is never blamed on the
    // signature.
    let Some(reference_provider) = reference_rpc::reference_provider(&at.chain).await else {
        return Refused(reference_rpc::NO_REFERENCE.into());
    };
    let verified = match super::activation::verify_signature_over(
        &reference_provider,
        Some(&reference_provider),
        &signers,
        &message,
        &sig,
        shown.signer_address,
        "the approval keys record",
    )
    .await
    {
        Ok(a) => a,
        Err(crate::error::Error::Rpc(_)) => {
            return Refused(reference_rpc::NO_REFERENCE.into());
        }
        Err(_) => {
            return Refused(
                "That signature is not from a wallet that controls this Safe on record, so \
                 nothing was changed."
                    .into(),
            );
        }
    };
    if shown
        .refused_signers
        .as_ref()
        .is_some_and(|h| h.contains(verified))
    {
        return Refused(
            "That signature is from your agent's own wallet, which never counts as the owner's. \
             Nothing was changed."
                .into(),
        );
    }
    let mut record = seen.clone();
    record.source = PinSource::OwnerPage;
    let written = match &current {
        Some(_) => owner_pin::replace_with_signer(&state_dir, &at.qs_key, &record, verified),
        None if unreadable => owner_pin::replace_unreadable(&state_dir, &record),
        None => owner_pin::save_first(&state_dir, &at.qs_key, &record),
    };
    match written {
        Ok(()) => {
            audit(ctx, name, &at, &record, Some(verified));
            Done(serde_json::json!({"confirmed": true, "signed_by": verified}))
        }
        Err(e) => Refused(e),
    }
}

fn audit(ctx: &PipelineCtx, name: &str, at: &Located, pin: &OwnerPin, signer: Option<Address>) {
    ctx.audit.record(
        "owner_wallets_confirmed",
        name,
        "n/a",
        crate::safety::audit_log::AuditOutcome::Attested,
        &serde_json::json!({
            "chain_id": at.chain_id,
            "safe": at.safe,
            "owners": pin.owners,
            "threshold": pin.threshold,
            "signed_by": signer,
        })
        .to_string(),
        None,
        None,
        None,
        None,
    );
}

#[cfg(test)]
#[path = "owner_pin_gate_tests.rs"]
mod tests;
