//! When setup needs package access and this Safe holds no key, `run_quick_setup`
//! sets the free key up right here (one operator-signed request, nothing paid) and
//! only stops when that fails, with plain words to relay.
use super::Service;
use crate::watchdog_settings::Identity;
use serde_json::{Value, json};

impl Service {
    /// The package-access step for `machine`: `None` when this Safe holds
    /// its key (already, or minted now), else the plain refusal.
    /// The stop a status read carries after a refused key request for
    /// `machine`'s Safe: the same `credential_step` a setup run gave (status,
    /// the owner's sentence, nothing to call) and its `next`. `None` when no
    /// request was refused in this process or the key is held.
    pub(crate) fn remembered_credential_stop(&self, machine: &str) -> Option<(Value, String)> {
        let cfg = self.machine_cfg(machine).ok()?;
        if cfg.safe.is_zero() {
            return None;
        }
        let answer = self.remembered_key_refusal(cfg.safe)?;
        let step = credential_step_for(&answer, Value::Null);
        let next = credential_next(&step);
        Some((step, next))
    }

    pub(crate) async fn quick_setup_credential_step(&self, machine: &str) -> Option<Value> {
        let cfg = self.machine_cfg(machine).ok()?;
        if cfg.safe.is_zero()
            || self
                .inner
                .credentials
                .key_for_safe("dialectic", cfg.safe)
                .is_some()
        {
            return None;
        }
        let identity = Identity {
            safe: machine.to_string(),
            expected_safe: cfg.safe,
            expected_chain_id: crate::chain::chain_id_for(&cfg.chain)?,
        };
        let identity_json = serde_json::to_value(&identity).ok()?;
        Some(
            match self
                .credential_acquire(super::AcquireArgs {
                    identity,
                    revision: None,
                })
                .await
            {
                Ok(answer) if answer["credential_available"] == true => return None,
                Ok(answer) => credential_step_for(&answer, identity_json),
                Err(e) => json!({
                    "status": "waiting",
                    "reason": crate::redact::scrub(&e),
                    "next": {"tool": "acquire_credential", "args": identity_json},
                }),
            },
        )
    }
}

/// The setup run's step for a key answer that made no key. A stop (the
/// country, a refused registration) and a wallet the service doesn't accept yet
/// name nothing to call; any other answer names `acquire_credential`, as before.
pub(crate) fn credential_step_for(answer: &Value, identity_json: Value) -> Value {
    let nothing_to_call = super::is_key_stop(answer) || answer["refusal"] == super::REFUSAL_NOT_YET;
    let mut step = json!({
        "status": answer["status"],
        "reason": answer["owner_words"],
        "next": if nothing_to_call {
            Value::Null
        } else {
            json!({"tool": "acquire_credential", "args": identity_json})
        },
    });
    if !answer["refusal"].is_null() {
        step["refusal"] = answer["refusal"].clone();
    }
    step
}

/// An 18-decimal amount (WETH or ETH base units) in plain decimal form,
/// without trailing zeros.
fn units18(base_units: &Value) -> Option<String> {
    let v = base_units
        .as_str()?
        .parse::<alloy::primitives::U256>()
        .ok()?;
    let text = alloy::primitives::utils::format_units(v, 18).ok()?;
    Some(if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    })
}

/// An 18-decimal amount for the owner, with at most
/// [`OWNER_DIGITS`] significant digits, rounded UP so a limit is never
/// understated. The exact figure stays in the step's `quote`.
pub(crate) fn plain_eth(base_units: &Value) -> Option<String> {
    plain_eth_with(base_units, OWNER_DIGITS)
}

/// [`plain_eth`] with `keep` significant digits.
fn plain_eth_with(base_units: &Value, keep: usize) -> Option<String> {
    use alloy::primitives::U256;
    let v = base_units.as_str()?.parse::<U256>().ok()?;
    let digits = v.to_string().len();
    let rounded = if digits > keep {
        let unit = U256::from(10u64).pow(U256::from(digits - keep));
        v.div_ceil(unit) * unit
    } else {
        v
    };
    units18(&Value::String(rounded.to_string()))
}

/// Significant digits in an owner-facing ETH amount (display only).
const OWNER_DIGITS: usize = 3;

/// The `next` sentence for a setup run stopped at this step.
pub(crate) fn credential_next(step: &Value) -> String {
    let said = step["reason"].as_str().unwrap_or_default();
    match step["status"].as_str() {
        Some("update_needed") => format!(
            "Relay credential_step.reason to the owner: {said} Then run run_quick_setup again once Orbit is updated."
        ),
        Some(crate::access_code::COUNTRY_NOT_SUPPORTED_CODE) => format!(
            "Relay credential_step.reason to the owner exactly as written and stop: {said} Do not run run_quick_setup again, do not ask for another access code, and do not suggest a VPN or another country."
        ),
        Some("waiting") => format!(
            "Package access couldn't be set up just now: {said} Run run_quick_setup again in a minute; nothing was charged."
        ),
        _ if step["refusal"] == super::REFUSAL_FINAL => format!(
            "Package access for this Safe couldn't be set up: {said} Relay it as written and stop; nothing was charged. Do not run run_quick_setup again for this: trying again will not change it."
        ),
        _ if step["refusal"] == super::REFUSAL_NOT_YET => format!(
            "Package access for this Safe couldn't be set up: {said} Relay it as written and wait; nothing was charged. Do not retry on your own; run run_quick_setup again when the owner says to try again."
        ),
        _ => format!(
            "Package access for this Safe couldn't be set up: {said} Relay it as written; nothing was charged."
        ),
    }
}

#[cfg(test)]
#[path = "credential_setup_step_tests.rs"]
mod tests;
