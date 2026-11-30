//! Versioned, payer-bound subscription review. Quoting never authorizes a send.
//! Legacy onboarding-subscribe.json is deliberately not a payment authority.
use super::subscribe::{HUB_CHAIN_ID, QuotedTier, USDC};
use alloy::primitives::{Address, keccak256};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub const VERSION: u32 = 1;
/// A quote is valid for 24 hours so a confirmation relayed by a person later still lands.
/// The terms are re-checked against the current signed catalog at payment
/// (`matches_current`), so a longer window never pays an old price.
pub const QUOTE_TTL: i64 = 24 * 60 * 60;
/// The two plain reasons a price quote can no longer be used. The pre-send check and the
/// payment step both speak these exact words.
pub const QUOTE_EXPIRED: &str =
    "This price quote has expired. I'll get a fresh one for you to confirm.";
pub const QUOTE_CHANGED: &str =
    "This price quote has changed since it was shown. I'll get a fresh one for you to confirm.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Payer {
    pub safe: String,
    pub chain: String,
    pub chain_id: u64,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub safe_address: Address,
    #[schemars(with = "crate::tools::arg_schema::EvmAddress")]
    pub module_address: Address,
}

impl Payer {
    pub fn validate(&self) -> Result<(), String> {
        if self.safe.is_empty()
            || self.safe.len() > 128
            || self.chain != "base"
            || self.chain_id != HUB_CHAIN_ID
            || self.safe_address.is_zero()
            || self.module_address.is_zero()
        {
            return Err(
                "Choose an explicit configured Base payer Safe; subscriptions use Base USDC only"
                    .into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub schema_version: u32,
    pub revision: u64,
    pub payer: Payer,
    pub curator: String,
    pub endpoint: String,
    pub catalog_digest: String,
    pub terms: QuotedTier,
    pub issued_at: i64,
    pub expires_at: i64,
    pub quote_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub payer: Payer,
    pub quote_digest: String,
}

impl Quote {
    pub fn reference(&self) -> Reference {
        Reference {
            payer: self.payer.clone(),
            quote_digest: self.quote_digest.clone(),
        }
    }
    fn digest(&self) -> Result<String, String> {
        let mut payload = self.clone();
        payload.quote_digest.clear();
        let canonical = serde_jcs::to_vec(&payload).map_err(|_| "Invalid quote")?;
        Ok(format!(
            "{:x}",
            keccak256([b"makinax-subscription-review/1\n".as_slice(), &canonical].concat())
        ))
    }
    pub fn validate(&self, now: i64) -> Result<(), String> {
        self.payer.validate()?;
        // A lapsed window and an altered quote are different problems with different next
        // steps, so they are told apart.
        let intact = self.schema_version == VERSION
            && self.issued_at <= now
            && self.expires_at > self.issued_at
            && self.expires_at - self.issued_at <= QUOTE_TTL
            && self.quote_digest == self.digest()?;
        if intact && self.expires_at <= now {
            return Err(QUOTE_EXPIRED.into());
        }
        if !intact {
            return Err(QUOTE_CHANGED.into());
        }
        Ok(())
    }
    /// Seconds left in the quote window at `now` (0 once it lapsed).
    pub fn valid_for_s(&self, now: i64) -> i64 {
        (self.expires_at - now).max(0)
    }
    pub fn matches_current(&self, current: &Self) -> bool {
        self.payer == current.payer
            && self.curator == current.curator
            && self.endpoint == current.endpoint
            && self.catalog_digest == current.catalog_digest
            && self.terms == current.terms
    }
}

/// Input index MUST already have passed the pinned catalog signature verifier.
pub fn from_verified_catalog(
    payer: Payer,
    endpoint: String,
    index: &serde_json::Value,
    tier: &str,
    now: i64,
) -> Result<Quote, String> {
    payer.validate()?;
    let origin =
        reqwest::Url::parse(&endpoint).map_err(|_| "Invalid subscription issuer origin")?;
    let loopback = origin
        .host_str()
        .and_then(|h| h.parse::<std::net::IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    if !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || origin.path() != "/"
        || !(origin.scheme() == "https" || (origin.scheme() == "http" && loopback))
    {
        return Err("Subscription issuer must be a credential-free HTTPS origin (literal loopback allowed for tests)".into());
    }
    if !matches!(tier, "basic" | "pro") {
        return Err("Select basic or pro before reviewing a payment".into());
    }
    let terms = super::subscribe::quote_catalog(index, tier, now.max(0) as u64)?
        .into_iter()
        .next()
        .ok_or("Tier not found")?;
    if terms.token.parse::<Address>().ok() != Some(USDC) {
        return Err("Unsupported billing currency".into());
    }
    let curator = index["curator"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Catalog curator is missing")?
        .to_string();
    let catalog_digest = format!(
        "{:x}",
        keccak256(serde_jcs::to_vec(index).map_err(|_| "Invalid catalog")?)
    );
    let next_terms = index["tiers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["id"].as_str() == Some(tier))
        .flat_map(|t| t["terms"].as_array().into_iter().flatten())
        .filter_map(|t| t["from_ts"].as_i64())
        .filter(|t| *t > now)
        .min();
    let expires_at = next_terms.map_or(now + QUOTE_TTL, |t| t.min(now + QUOTE_TTL));
    let mut quote = Quote {
        schema_version: VERSION,
        revision: 0,
        payer,
        curator,
        endpoint,
        catalog_digest,
        terms,
        issued_at: now,
        expires_at,
        quote_digest: String::new(),
    };
    quote.quote_digest = quote.digest()?;
    quote.validate(now)?;
    Ok(quote)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub quote: Quote,
    pub confirmed_at: Option<i64>,
}

fn path(state: &Path, payer: &Payer) -> PathBuf {
    // Full identity is also compared after read; no address/chain aliasing.
    let key = keccak256(serde_json::to_vec(payer).expect("Payer serializes"));
    state
        .join("subscription-consent")
        .join(format!("{key:x}.json"))
}

/// The subscription-collection lock is held by another review, collection or reconciliation.
/// Every refusal built from it carries the typed `subscription_busy` code, whichever tool
/// meets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

pub const BUSY: &str = "Subscription review, collection or reconciliation is already in progress";

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(BUSY)
    }
}

impl From<Busy> for String {
    fn from(_: Busy) -> Self {
        BUSY.into()
    }
}

impl From<Busy> for rmcp::ErrorData {
    fn from(_: Busy) -> Self {
        busy_error(BUSY)
    }
}

impl From<Busy> for crate::Error {
    fn from(_: Busy) -> Self {
        crate::Error::SubscriptionBusy
    }
}

/// The typed refusal: `data.code = "subscription_busy"`, `retry = true`.
pub fn busy_error(message: &str) -> rmcp::ErrorData {
    rmcp::ErrorData::invalid_params(
        message.to_string(),
        Some(serde_json::json!({"code": "subscription_busy", "retry": true})),
    )
}

pub fn lock(state: &Path) -> Result<crate::watchdog_runtime::StartupLock, Busy> {
    crate::watchdog_runtime::StartupLock::acquire(&state.join("subscription-collection"))
        .map_err(|_| Busy)
}

/// Read-only; unreadable state is not treated as a fresh/unconfirmed purchase.
pub fn load(state: &Path, payer: &Payer) -> Result<Option<Review>, String> {
    let file_path = path(state, payer);
    if let Ok(meta) = std::fs::symlink_metadata(file_path.parent().unwrap())
        && (!meta.is_dir() || meta.file_type().is_symlink())
    {
        return Err("Invalid subscription review directory".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(file_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Subscription review unavailable; no payment authorized".into()),
    };
    if !file
        .metadata()
        .map_err(|_| "Cannot inspect subscription review")?
        .is_file()
    {
        return Err("Invalid subscription review file".into());
    }
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read subscription review")?;
    if bytes.len() > 65536 {
        return Err("Subscription review too large".into());
    }
    let review: Review = serde_json::from_slice(&bytes)
        .map_err(|_| "Subscription review corrupt; no payment authorized")?;
    if review.quote.payer != *payer || review.quote.quote_digest != review.quote.digest()? {
        return Err("Subscription review identity mismatch".into());
    }
    Ok(Some(review))
}

fn save(state: &Path, review: &Review) -> Result<(), String> {
    use std::io::Write;
    let destination = path(state, &review.quote.payer);
    let parent = destination.parent().unwrap();
    if let Ok(meta) = std::fs::symlink_metadata(parent)
        && (!meta.is_dir() || meta.file_type().is_symlink())
    {
        return Err("Invalid subscription review directory".into());
    }
    std::fs::create_dir_all(parent).map_err(|_| "Cannot create subscription review directory")?;
    crate::perms::harden_dir(parent).map_err(|_| "Cannot secure subscription review directory")?;
    let mut file =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "Cannot stage subscription review")?;
    file.write_all(&serde_json::to_vec(review).map_err(|_| "Cannot encode review")?)
        .map_err(|_| "Cannot write subscription review")?;
    file.as_file()
        .sync_all()
        .map_err(|_| "Cannot sync subscription review")?;
    file.persist(&destination)
        .map_err(|_| "Cannot persist subscription review")?;
    std::fs::File::open(parent)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Cannot sync subscription review directory")?;
    Ok(())
}

/// Caller holds the collection lock across fresh network reads and mutations.
/// A refresh of identical unexpired terms preserves the user's review/consent.
pub fn stage_locked(state: &Path, mut quote: Quote, now: i64) -> Result<Review, String> {
    quote.validate(now)?;
    if let Some(old) = load(state, &quote.payer)? {
        if old.quote.validate(now).is_ok() && old.quote.matches_current(&quote) {
            return Ok(old);
        }
        quote.revision = old
            .quote
            .revision
            .checked_add(1)
            .ok_or("Subscription review revision exhausted")?;
        quote.quote_digest = quote.digest()?;
    }
    let review = Review {
        quote,
        confirmed_at: None,
    };
    save(state, &review)?;
    Ok(review)
}

/// Withdraw a confirmation this exact reference holds
/// (caller holds the collection lock). Narrowing only: a review for another
/// reference is left alone.
#[cfg(feature = "write")]
pub fn unconfirm_locked(state: &Path, reference: &Reference) -> Result<(), String> {
    if let Some(mut review) = load(state, &reference.payer)?
        && review.quote.reference() == *reference
        && review.confirmed_at.is_some()
    {
        review.confirmed_at = None;
        save(state, &review)?;
    }
    Ok(())
}

pub fn confirm_locked(
    state: &Path,
    expected: &Reference,
    current: &Quote,
    now: i64,
) -> Result<Review, String> {
    current.validate(now)?;
    let mut review = load(state, &expected.payer)?
        .ok_or("Subscription not confirmed: present_subscription_quote first")?;
    review.quote.validate(now)?;
    if review.quote.reference() != *expected || !review.quote.matches_current(current) {
        return Err(
            "Subscription quote/scope changed; present_subscription_quote and review again".into(),
        );
    }
    // Asking again is a new attempt, so an earlier refused collection no longer describes it.
    crate::onboard::paid_progress::clear_refusal(
        state,
        review.quote.payer.safe_address,
        &review.quote.curator,
        &review.quote.endpoint,
        &review.quote.terms.tier_id,
    );
    // Repeated clicks/reloads do not create a new payment authorization.
    if review.confirmed_at.is_none() {
        review.confirmed_at = Some(now);
        save(state, &review)?;
    }
    Ok(review)
}

pub fn authorize(
    state: &Path,
    expected: &Reference,
    tier: &str,
    now: i64,
) -> Result<Review, String> {
    let review = load(state, &expected.payer)?
        .ok_or("Subscription not confirmed: present_subscription_quote first")?;
    review.quote.validate(now)?;
    if review.quote.reference() != *expected
        || review.quote.terms.tier_id != tier
        || review.confirmed_at.is_none()
    {
        return Err("Subscription not confirmed for this exact payer and quote; present_subscription_quote and confirm_subscription".into());
    }
    Ok(review)
}

/// A collected, not-yet-indexed payment for this payer, bounded by the
/// reviewed quote's own period. Unreadable state makes no claim.
pub fn activating_payment(
    state: &Path,
    payer: &Payer,
    now: i64,
) -> Option<crate::onboard::paid_progress::Progress> {
    let review = load(state, payer).ok().flatten()?;
    let terms = review.quote.terms;
    crate::onboard::paid_progress::activating_for(
        state,
        payer.safe_address,
        (&review.quote.curator, &review.quote.endpoint),
        now,
        |tier| (tier == terms.tier_id).then_some(terms.period_s),
    )
    .into_iter()
    .next()
}

/// The code of a collection refusal that still stands for the confirmed payment `reference`
/// names: the curator refused it before anything was pulled, and no newer confirmation or
/// attempt has replaced it.
pub fn standing_refusal(state: &Path, reference: &Reference, tier: &str) -> Option<String> {
    let review = load(state, &reference.payer).ok().flatten()?;
    if review.quote.reference() != *reference || review.quote.terms.tier_id != tier {
        return None;
    }
    let progress = crate::onboard::paid_progress::load(
        state,
        reference.payer.safe_address,
        &review.quote.curator,
        &review.quote.endpoint,
        tier,
    )
    .ok()
    .flatten()?;
    crate::onboard::paid_progress::standing_refusal(state, &progress, review.confirmed_at?)
}

/// The window left on the stored quote when it is the one `reference`
/// names. `(expires_at, valid_for_s)`; `None` when no such quote is stored.
pub fn window(state: &Path, reference: &Reference, now: i64) -> Option<(i64, i64)> {
    let review = load(state, &reference.payer).ok().flatten()?;
    (review.quote.reference() == *reference)
        .then(|| (review.quote.expires_at, review.quote.valid_for_s(now)))
}

pub fn picture(state: &Path, payer: &Payer, now: i64) -> serde_json::Value {
    match load(state, payer) {
        // An expired quote is history, not an offer. Hide it in the view only: the file's
        // revision must survive (see
        // `rapid_tier_switch_back_never_resurrects_an_old_review_reference`).
        Ok(Some(review)) if review.quote.validate(now).is_err() => serde_json::json!({
            // This is the QUOTE that expired, not the plan. The plan's own state is the
            // billing answer's (`present_subscription_quote` lays it over this as `status`).
            "confirmed": false,
            "quote_status": "expired",
            "quote_tier": review.quote.terms.tier_id,
            "next": super::subscribe::present_next(),
        }),
        Ok(Some(review)) => {
            let confirmed = review.confirmed_at.is_some() && review.quote.validate(now).is_ok();
            serde_json::json!({"confirmed":confirmed,"tier":review.quote.terms.tier_id,"payment":review.quote.reference(),"quote":review.quote,"next":if confirmed { super::subscribe::collect_next(&review.quote.terms.tier_id) } else { super::subscribe::present_next().to_string() }})
        }
        Ok(None) => serde_json::json!({"confirmed":false,"next":super::subscribe::present_next()}),
        Err(_) => {
            // The quote review's own state, kept apart from the plan's `status` that the
            // quote lays over this.
            serde_json::json!({"confirmed":false,"quote_status":"unavailable","next":"Subscription review unavailable. Resolve local state before any payment."})
        }
    }
}

/// Scope is selected by signed-package position provenance, NOT by operation
/// kind, neutral mandate direction, token symbol, or a UI label.
#[cfg(feature = "write")]
pub fn approval_action<'a>(
    lib: &'a crate::instructions::InstructionLibrary,
    built: &crate::writes::BuiltCall,
    cfg: &crate::settings::MachineConfig,
    provenance: &crate::packages::provenance::MachineProvenance,
) -> Result<Option<&'a crate::instructions::Action>, String> {
    use crate::chain::module::IMakinaXModule as Module;
    use alloy::sol_types::{SolCall, SolValue};
    if built.to != cfg.module {
        return Ok(None);
    }
    let instruction = if built
        .data
        .starts_with(&Module::managePositionCall::SELECTOR)
    {
        Module::managePositionCall::abi_decode(&built.data)
            .map_err(|_| "Malformed managePosition calldata")?
            .mgmt
    } else if built.data.starts_with(&Module::harvestCall::SELECTOR) {
        Module::harvestCall::abi_decode(&built.data)
            .map_err(|_| "Malformed harvest calldata")?
            .instruction
    } else {
        return Ok(None);
    };
    if !provenance
        .governors_of(&instruction.positionId.to_string())
        .iter()
        .any(|p| p.package_id == crate::onboard::corridor::BASIC_OPS)
    {
        return Ok(None);
    }
    for action in lib.iter().filter(|a| {
        a.instruction.position_id == instruction.positionId
            && a.kind == crate::instructions::ActionKind::Management
    }) {
        if let Ok(expected) =
            crate::instructions::builder::build_instruction(action, &Default::default())
            && expected.abi_encode() == instruction.abi_encode()
        {
            return Ok(Some(action));
        }
    }
    Err("Subscription calldata does not match an exact signed management action".into())
}

#[cfg(feature = "write")]
pub fn approval_reference(
    state: &Path,
    payer: &Payer,
    action: &crate::instructions::Action,
    now: i64,
) -> Result<Option<Reference>, String> {
    use alloy::primitives::{U128, U256};
    let instruction = &action.instruction;
    if action.kind == crate::instructions::ActionKind::Accounting {
        return Ok(None);
    }
    if action.kind != crate::instructions::ActionKind::Management
        || instruction.is_debt
        || instruction.commands.len() != 1
        || !instruction.inputs_slots.is_empty()
        || !action.params.is_empty()
    {
        return Err(
            "Subscription approval must be an exact pinned single-call management instruction"
                .into(),
        );
    }
    let command = instruction.commands[0].as_slice();
    if command[..4] != keccak256("approve(address,uint256)")[..4]
        || command[4] != 1
        || command[7..12] != [255, 0, 0, 0, 255]
        || Address::from_slice(&command[12..]) != USDC
    {
        return Err("Unsupported subscription approval command".into());
    }
    let word = |slot: u8| -> Result<&[u8], String> {
        let slot = usize::from(slot);
        if slot >= 128 || (instruction.bitmap & (U128::from(1u128 << 127) >> slot)).is_zero() {
            return Err("Subscription argument is not pinned".into());
        }
        let word = instruction
            .state
            .get(slot)
            .ok_or("Missing approval argument")?;
        if word.len() != 32 {
            return Err("Invalid subscription argument".into());
        }
        Ok(word.as_ref())
    };
    let recipient = word(command[5])?;
    if recipient[..12] != [0; 12] {
        return Err("Invalid subscription recipient".into());
    }
    let amount = U256::from_be_slice(word(command[6])?);
    if amount.is_zero() {
        return Ok(None);
    } // Revocation cannot authorize a charge.
    let review = load(state, payer)?.ok_or(
        "Subscription approval not confirmed; present_subscription_quote then confirm_subscription",
    )?;
    let reference = review.quote.reference();
    let authorized = authorize(state, &reference, &review.quote.terms.tier_id, now)?;
    if authorized.quote.terms.spender.parse::<Address>().ok()
        != Some(Address::from_slice(&recipient[12..]))
        || authorized.quote.terms.amount_raw.parse::<U256>().ok() != Some(amount)
    {
        return Err("Signed subscription approval does not match the confirmed recipient and exact one-period amount; update the package/root or review the correct tier".into());
    }
    Ok(Some(reference))
}

/// Test helper: move the stored quote `by_s` seconds into the past, keeping it
/// intact (digest recomputed) and its confirmation.
#[cfg(all(test, feature = "write"))]
pub(crate) fn backdate(state: &Path, payer: &Payer, by_s: i64) {
    let mut review = load(state, payer).unwrap().unwrap();
    review.quote.issued_at -= by_s;
    review.quote.expires_at -= by_s;
    review.quote.quote_digest = review.quote.digest().unwrap();
    save(state, &review).unwrap();
}

/// A well-formed quote for tests in other modules.
#[cfg(all(test, feature = "write"))]
pub(crate) fn test_quote(payer: Payer, spender: Address, amount_raw: &str, now: i64) -> Quote {
    let mut q = Quote {
        schema_version: VERSION,
        revision: 0,
        payer,
        curator: "test".into(),
        endpoint: "https://issuer.example".into(),
        catalog_digest: "catalog1".into(),
        terms: QuotedTier {
            package_id: "test/subscription".into(),
            tier_id: "basic".into(),
            amount_raw: amount_raw.into(),
            amount_human: "0.002".into(),
            period_s: 120,
            token: USDC.to_string(),
            token_symbol: "USDC".into(),
            spender: spender.to_string(),
            source: "signed_catalog".into(),
        },
        issued_at: now,
        expires_at: now + QUOTE_TTL,
        quote_digest: String::new(),
    };
    q.quote_digest = q.digest().unwrap();
    q
}

#[cfg(test)]
mod tests {
    use super::*;
    /// While a collected payment is unindexed, no new quote is offered.
    #[test]
    fn a_payment_being_indexed_blocks_a_new_quote() {
        let d = tempfile::tempdir().unwrap();
        let q = quote(100);
        stage_locked(d.path(), q.clone(), 100).unwrap();
        assert!(activating_payment(d.path(), &payer(), 150).is_none());
        let mut p = crate::onboard::paid_progress::Progress {
            safe: payer().safe_address,
            curator: q.curator.clone(),
            endpoint: q.endpoint.clone(),
            tier: q.terms.tier_id.clone(),
            confirmation_unix: 100,
            started_unix: 110,
            state: "awaiting_index".into(),
            tx_hash: Some(format!("0x{}", "cd".repeat(32))),
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            paid_at: None,
            renewal_period: None,
        };
        crate::onboard::paid_progress::save(d.path(), &p).unwrap();
        assert!(activating_payment(d.path(), &payer(), 150).is_some());
        // A record from another curator is not this payment.
        let mut other = p.clone();
        other.curator = "someone-else".into();
        other.tx_hash = Some(format!("0x{}", "ee".repeat(32)));
        std::fs::remove_dir_all(d.path().join("subscription-progress")).unwrap();
        crate::onboard::paid_progress::save(d.path(), &other).unwrap();
        assert!(activating_payment(d.path(), &payer(), 150).is_none());
        crate::onboard::paid_progress::save(d.path(), &p).unwrap();
        assert!(
            activating_payment(d.path(), &payer(), 110 + 120 + 1).is_none(),
            "the quote's period is 120 s; after it, no claim"
        );
        p.state = "active".into();
        crate::onboard::paid_progress::save(d.path(), &p).unwrap();
        assert!(activating_payment(d.path(), &payer(), 150).is_none());
    }

    /// An expired quote is history, not an offer. The view hides it;
    /// the file stays, so the next quote moves the revision on.
    #[test]
    fn an_expired_quote_is_hidden_but_its_file_stays() {
        let d = tempfile::tempdir().unwrap();
        stage_locked(d.path(), quote(100), 100).unwrap();
        let live = picture(d.path(), &payer(), 101);
        assert!(live.get("quote").is_some(), "a live quote is shown: {live}");
        let later = 100 + QUOTE_TTL + 1;
        let shown = picture(d.path(), &payer(), later);
        assert_eq!(shown["quote_status"], "expired", "{shown}");
        assert!(
            shown.get("status").is_none(),
            "the plan is not the quote: {shown}"
        );
        assert!(
            shown.get("quote").is_none() && shown.get("payment").is_none(),
            "{shown}"
        );
        assert_eq!(shown["confirmed"], false);
        assert_eq!(shown["next"], super::super::subscribe::present_next());
        assert!(
            path(d.path(), &payer()).exists(),
            "hiding is a view change only"
        );
        let again = stage_locked(d.path(), quote(later), later).unwrap();
        assert_eq!(again.quote.revision, 1, "a re-quote moves the revision on");
    }

    /// A lapsed window and an altered quote are told apart, in plain
    /// words, and the time left is exposed.
    #[test]
    fn expired_and_changed_are_different_plain_reasons() {
        let q = quote(100);
        assert_eq!(q.validate(100 + QUOTE_TTL), Err(QUOTE_EXPIRED.to_string()));
        let mut tampered = q.clone();
        tampered.terms.amount_raw = "9999".into();
        assert_eq!(tampered.validate(101), Err(QUOTE_CHANGED.to_string()));
        for m in [QUOTE_EXPIRED, QUOTE_CHANGED] {
            for banned in ["present_subscription_quote", "digest", "expires_at", "_"] {
                assert!(!m.contains(banned), "{m}");
            }
        }
        assert_eq!(q.valid_for_s(100), QUOTE_TTL);
        assert_eq!(q.valid_for_s(100 + QUOTE_TTL + 5), 0);
        let d = tempfile::tempdir().unwrap();
        stage_locked(d.path(), q.clone(), 100).unwrap();
        assert_eq!(
            window(d.path(), &q.reference(), 160),
            Some((100 + QUOTE_TTL, QUOTE_TTL - 60))
        );
        let other = quote(500).reference();
        assert_eq!(window(d.path(), &other, 160), None);
    }
    fn payer() -> Payer {
        Payer {
            safe: "base-safe".into(),
            chain: "base".into(),
            chain_id: 8453,
            safe_address: Address::repeat_byte(1),
            module_address: Address::repeat_byte(2),
        }
    }
    fn quote(now: i64) -> Quote {
        let mut q = Quote {
            schema_version: VERSION,
            revision: 0,
            payer: payer(),
            curator: "test".into(),
            endpoint: "https://issuer.example".into(),
            catalog_digest: "catalog1".into(),
            terms: QuotedTier {
                package_id: "test/subscription".into(),
                tier_id: "basic".into(),
                amount_raw: "2000".into(),
                amount_human: "0.002".into(),
                period_s: 120,
                token: USDC.to_string(),
                token_symbol: "USDC".into(),
                spender: Address::repeat_byte(3).to_string(),
                source: "signed_catalog".into(),
            },
            issued_at: now,
            expires_at: now + QUOTE_TTL,
            quote_digest: String::new(),
        };
        q.quote_digest = q.digest().unwrap();
        q
    }
    #[test]
    fn quote_is_not_consent_and_reload_repeat_confirmation_is_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let q = quote(100);
        let r = q.reference();
        stage_locked(d.path(), q.clone(), 100).unwrap();
        assert!(authorize(d.path(), &r, "basic", 101).is_err());
        confirm_locked(d.path(), &r, &q, 102).unwrap();
        let refreshed = stage_locked(d.path(), quote(103), 103).unwrap();
        assert_eq!(refreshed.quote.reference(), r);
        assert_eq!(
            confirm_locked(d.path(), &r, &q, 104).unwrap().confirmed_at,
            Some(102)
        );
        assert!(authorize(d.path(), &r, "basic", 104).is_ok());
        assert!(authorize(d.path(), &r, "pro", 104).is_err());
        assert!(authorize(d.path(), &r, "basic", 100 + QUOTE_TTL + 1).is_err());
    }
    #[test]
    fn changed_terms_payer_tier_revision_or_expiry_never_reuse_consent() {
        let d = tempfile::tempdir().unwrap();
        let q = quote(100);
        let r = q.reference();
        stage_locked(d.path(), q.clone(), 100).unwrap();
        confirm_locked(d.path(), &r, &q, 101).unwrap();
        for change in 0..8 {
            let mut changed = q.clone();
            match change {
                0 => changed.terms.amount_raw = "3000".into(),
                1 => changed.terms.spender = Address::repeat_byte(4).to_string(),
                2 => changed.terms.tier_id = "pro".into(),
                3 => changed.catalog_digest = "catalog2".into(),
                4 => changed.payer.safe_address = Address::repeat_byte(5),
                5 => changed.payer.module_address = Address::repeat_byte(5),
                6 => changed.endpoint = "https://other.example".into(),
                _ => changed.terms.period_s = 240,
            };
            changed.quote_digest = changed.digest().unwrap();
            assert!(confirm_locked(d.path(), &r, &changed, 102).is_err());
        }
        let mut changed = q.clone();
        changed.terms.amount_raw = "3000".into();
        changed.quote_digest = changed.digest().unwrap();
        let staged = stage_locked(d.path(), changed, 103).unwrap();
        assert!(staged.confirmed_at.is_none());
        assert!(authorize(d.path(), &r, "basic", 104).is_err());
    }
    #[test]
    fn legacy_and_corrupt_state_are_not_payment_authority() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("onboarding-subscribe.json"),
            br#"{"confirmed":true,"tier":"pro","recorded_unix":100}"#,
        )
        .unwrap();
        assert!(authorize(d.path(), &quote(100).reference(), "pro", 101).is_err());
        stage_locked(d.path(), quote(100), 100).unwrap();
        std::fs::write(path(d.path(), &payer()), b"{").unwrap();
        assert!(load(d.path(), &payer()).is_err());
        assert!(stage_locked(d.path(), quote(101), 101).is_err());
    }
    #[test]
    fn rapid_tier_switch_back_never_resurrects_an_old_review_reference() {
        let d = tempfile::tempdir().unwrap();
        let basic = quote(100);
        let reference = basic.reference();
        stage_locked(d.path(), basic.clone(), 100).unwrap();
        confirm_locked(d.path(), &reference, &basic, 100).unwrap();
        let mut pro = basic.clone();
        pro.terms.tier_id = "pro".into();
        pro.quote_digest = pro.digest().unwrap();
        stage_locked(d.path(), pro, 100).unwrap();
        let back = stage_locked(d.path(), basic.clone(), 100).unwrap();
        assert_ne!(back.quote.reference(), reference);
        assert!(back.confirmed_at.is_none());
        assert!(confirm_locked(d.path(), &reference, &basic, 100).is_err());
    }
    #[test]
    fn non_base_payer_is_never_silently_substituted() {
        let mut p = payer();
        p.chain = "mainnet".into();
        p.chain_id = 1;
        assert!(p.validate().is_err());
    }
    #[cfg(feature = "write")]
    #[test]
    fn signed_approval_requires_exact_reviewed_amount_recipient_and_live_consent() {
        use alloy::primitives::{Bytes, FixedBytes, U128, U256};
        let d = tempfile::tempdir().unwrap();
        let q = quote(100);
        let r = q.reference();
        let mut command = [0u8; 32];
        command[..4].copy_from_slice(&keccak256("approve(address,uint256)")[..4]);
        command[4..12].copy_from_slice(&[1, 0, 1, 255, 0, 0, 0, 255]);
        command[12..].copy_from_slice(USDC.as_slice());
        let mut receiver = [0u8; 32];
        receiver[12..].fill(3);
        let mut action = crate::instructions::Action {
            qualified_name: "approve.approve_spender.basic".into(),
            protocol: "approve".into(),
            action: "approve_spender".into(),
            token: "basic".into(),
            kind: crate::instructions::ActionKind::Management,
            leaf_hash: Default::default(),
            params: vec![],
            proof: vec![],
            instruction: transpiler::types::MakinaInstruction {
                position_id: U256::from(1001),
                description: None,
                tags: vec![],
                is_debt: false,
                group_id: U256::ZERO,
                instruction_type: transpiler::types::InstructionType::Management,
                affected_tokens: vec![],
                position_tokens: vec![],
                commands: vec![FixedBytes::from(command)],
                state: vec![
                    Bytes::copy_from_slice(&receiver),
                    Bytes::copy_from_slice(&U256::from(2000).to_be_bytes::<32>()),
                ],
                bitmap: U128::from(3u128 << 126),
                inputs_slots: vec![],
            },
        };
        stage_locked(d.path(), q.clone(), 100).unwrap();
        assert!(approval_reference(d.path(), &payer(), &action, 101).is_err());
        confirm_locked(d.path(), &r, &q, 101).unwrap();
        assert_eq!(
            approval_reference(d.path(), &payer(), &action, 102).unwrap(),
            Some(r)
        );
        assert!(approval_reference(d.path(), &payer(), &action, 100 + QUOTE_TTL + 1).is_err());
        action.instruction.state[1] = Bytes::copy_from_slice(&U256::MAX.to_be_bytes::<32>());
        assert!(approval_reference(d.path(), &payer(), &action, 102).is_err());
        action.instruction.state[1] = Bytes::copy_from_slice(&U256::ZERO.to_be_bytes::<32>());
        assert!(
            approval_reference(d.path(), &payer(), &action, 1000)
                .unwrap()
                .is_none()
        );
    }
    #[cfg(unix)]
    #[test]
    fn symlink_state_refused() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("subscription-consent")).unwrap();
        assert!(stage_locked(d.path(), quote(100), 100).is_err());
    }
}
