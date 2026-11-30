//! Every send of a subscription approval re-checks the confirmed quote against the signed
//! catalog's CURRENT terms, so a quote that stays valid for a day can never pay terms the
//! curator has since changed or withdrawn. The owner checkout and the agent-executed path
//! both meet here before anything is signed. Fails closed: a catalog that can't be read or
//! verified refuses the send.

use super::subscription_consent::{self as consent, Payer, QUOTE_CHANGED, Quote, Reference};

/// When the current terms could not be read or verified. Nothing is sent.
pub const TERMS_UNCHECKED: &str =
    "The plan's terms couldn't be checked just now. Nothing was paid.";

/// The current signed terms for `payer` at `tier`, from the identity-pinned
/// catalog configured on this machine (the same read `present_subscription_quote` uses).
pub async fn current_quote(
    settings: &crate::settings::Settings,
    payer: &Payer,
    tier: &str,
    now: i64,
) -> Result<Quote, String> {
    use crate::packages::catalog::{
        FEED_CURATOR, catalog_request, feed_origin, fetch_verified_pricing,
    };
    let configured = settings
        .packages
        .catalog_url
        .as_deref()
        .ok_or("No verified subscription catalog configured")?;
    let creds = crate::credentials::CredentialStore::new(settings.credentials_dir());
    let stored = creds.curator_credential(FEED_CURATOR);
    let stored = stored
        .as_ref()
        .map(|c| (c.api_key.as_str(), c.validated_against.as_deref()));
    let (url, bearer) = catalog_request(configured, stored, None).ok_or("Catalog refused")?;
    let index =
        fetch_verified_pricing(&url, &settings.packages.trusted_curators, bearer.as_deref())
            .await?;
    consent::from_verified_catalog(payer.clone(), feed_origin(&url), &index, tier, now)
}

/// The reviewed quote against the current read. Pure.
pub fn judge(reviewed: &Quote, current: Result<Quote, String>) -> Result<(), String> {
    let current = current.map_err(|_| TERMS_UNCHECKED.to_string())?;
    if reviewed.matches_current(&current) {
        Ok(())
    } else {
        Err(QUOTE_CHANGED.into())
    }
}

/// The confirmed review behind `reference` still matches the signed
/// catalog's current terms. Refuses when the review is gone or different,
/// when the terms changed, and when they can't be read.
pub async fn still_current(
    settings: &crate::settings::Settings,
    reference: &Reference,
    now: i64,
) -> Result<(), String> {
    let review = consent::load(&settings.state_dir(), &reference.payer)?
        .filter(|r| r.quote.reference() == *reference)
        .ok_or(QUOTE_CHANGED)?;
    let current = current_quote(settings, &reference.payer, &review.quote.terms.tier_id, now).await;
    judge(&review.quote, current)
}

#[cfg(test)]
#[path = "subscription_terms_tests.rs"]
mod tests;
