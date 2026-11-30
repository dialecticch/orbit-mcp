//! Restricted chart contract. Does not change NAV or bridge accounting.
use super::{PortfolioDoc, Signed};
use alloy::primitives::Address;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub struct Input<'a> {
    pub doc: &'a PortfolioDoc,
    pub safe: Address,
    /// Observed accountingCurrency == address(0), at doc.block.
    pub usd_reference: bool,
}

/// The counted Hyperliquid Core value folds into the HyperEVM
/// row (funds sit on Core, the user thinks of the chain); a partial Core read
/// makes the chart unavailable rather than showing a row that is too small.
pub struct CoreFold {
    pub usd: Signed,
    pub partial: bool,
}

pub fn build(
    inputs: &[Input<'_>],
    fresh: bool,
    complete: bool,
    now: i64,
    core: Option<CoreFold>,
) -> Value {
    let unavailable = |reason: &str| {
        json!({"status":"unavailable", "reason":reason,
        "scope":"all_configured_safes", "currency":"USD", "chains":[]})
    };
    if !fresh {
        return unavailable("Refresh all Safes to calculate chain allocation.");
    }
    if !complete || inputs.is_empty() {
        return unavailable("Some Safe data is unavailable.");
    }
    if core.as_ref().is_some_and(|c| c.partial) {
        return unavailable("Some Hyperliquid Core values are not verified yet.");
    }
    let mut identities = BTreeSet::new();
    let mut chains: BTreeMap<u64, (String, Signed)> = BTreeMap::new();
    for input in inputs {
        let doc = input.doc;
        let Some(id) = crate::chain::chain_id_for(&doc.chain) else {
            return unavailable("A Safe has an unknown chain identity.");
        };
        if input.safe.is_zero() || !identities.insert((id, input.safe)) {
            return unavailable("Safe identities are missing or duplicated.");
        }
        let age = chrono::DateTime::parse_from_rfc3339(&doc.as_of)
            .ok()
            .map(|t| now - t.timestamp());
        if !age.is_some_and(|age| (0..=60).contains(&age))
            || !(0..=60).contains(&doc.data_age_seconds)
        {
            return unavailable("Some Safe data is stale.");
        }
        if !input.usd_reference
            || doc.nav.decimals != Some(18)
            || doc.nav.currency != super::ORACLE_REFERENCE_CURRENCY
        {
            return unavailable("Safes do not share a verified USD reference basis.");
        }
        if !doc.warnings.is_empty()
            || doc.positions.iter().any(|p| {
                p.exposure_raw.is_none()
                    && !p
                        .display
                        .holding_evidence
                        .as_ref()
                        .is_some_and(|h| h.state == "zero")
            })
            || doc.idle_balances.iter().any(|b| b.value.is_none())
        {
            return unavailable("Some holdings data is incomplete.");
        }
        if !doc.bridges_in_flight.is_empty() {
            return unavailable("A bridge is still in flight.");
        }
        let Ok(value) = Signed::parse_humanized(&doc.nav.amount, 18) else {
            return unavailable("A Safe value is unavailable.");
        };
        if value.is_negative() {
            return unavailable("Negative Safe value cannot be shown as allocation percentages.");
        }
        let row = chains
            .entry(id)
            .or_insert_with(|| (crate::kit_chain::canonicalize(&doc.chain), Signed::ZERO));
        let Some(sum) = row.1.abs().checked_add(value.abs()) else {
            return unavailable("Combined value is out of range.");
        };
        row.1 = Signed::credit(sum);
    }
    let mut core_usd = None;
    if let Some(core) = core.filter(|c| !c.usd.is_zero()) {
        if core.usd.is_negative() {
            return unavailable("Negative Safe value cannot be shown as allocation percentages.");
        }
        let row = chains
            .entry(999)
            .or_insert_with(|| ("hyperevm".to_owned(), Signed::ZERO));
        let Some(sum) = row.1.abs().checked_add(core.usd.abs()) else {
            return unavailable("Combined value is out of range.");
        };
        row.1 = Signed::credit(sum);
        core_usd = Some(core.usd.humanize(18));
    }
    if !chains.values().any(|(_, v)| v.is_positive()) {
        return unavailable("There is no positive value to allocate.");
    }
    let rows: Vec<Value> = chains
        .into_iter()
        .map(|(id, (chain, value))| {
            let mut row = json!({"chain":chain,"chain_id":id,"value":value.humanize(18)});
            if id == 999
                && let Some(core) = &core_usd
            {
                row["core_usd"] = json!(core);
            }
            row
        })
        .collect();
    json!({"status":"available", "reason":null, "scope":"all_configured_safes", "currency":"USD", "chains":rows})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn doc() -> PortfolioDoc {
        serde_json::from_value(json!({"machine":"a","chain":"base","as_of":"2026-09-12T00:00:00Z",
            "block":1,"data_age_seconds":0,"nav":{"amount":"10","currency":"USD (oracle reference)","decimals":18},
            "idle_balances":[],"positions":[],"guardrails":{"operating_mode":"OPEN","max_swap_loss_bps":0,"paused":false,"suspended":false,
            "max_pos_increase_loss_bps":0,"max_pos_decrease_loss_bps":0,"instr_cooldown_s":0,"root":"0x0","root_matches_local_rootfile":true},
            "bridges_in_flight":[],"warnings":[]})).unwrap()
    }
    #[test]
    fn chain_allocation_requires_fresh_complete_unique_verified_data() {
        let d = doc();
        let now = chrono::DateTime::parse_from_rfc3339(&d.as_of)
            .unwrap()
            .timestamp();
        let address = Address::repeat_byte(1);
        let input = |doc| Input {
            doc,
            safe: address,
            usd_reference: true,
        };
        assert_eq!(
            build(&[input(&d)], true, true, now, None)["status"],
            "available"
        );
        assert_eq!(
            build(&[input(&d), input(&d)], true, true, now, None)["status"],
            "unavailable"
        );
        assert_eq!(
            build(&[input(&d)], false, true, now, None)["status"],
            "unavailable"
        );
        assert_eq!(
            build(&[input(&d)], true, false, now, None)["status"],
            "unavailable"
        );
        assert_eq!(
            build(&[input(&d)], true, true, now + 61, None)["status"],
            "unavailable"
        );
        assert_eq!(
            build(
                &[Input {
                    doc: &d,
                    safe: address,
                    usd_reference: false
                }],
                true,
                true,
                now,
                None
            )["status"],
            "unavailable"
        );
        let mut negative = d.clone();
        negative.nav.amount = "-1".into();
        assert_eq!(
            build(
                &[Input {
                    doc: &negative,
                    safe: address,
                    usd_reference: true
                }],
                true,
                true,
                now,
                None
            )["status"],
            "unavailable"
        );
    }
}
