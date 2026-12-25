//! Exposure netting and the cross-safe roll-up.
//!
//! Disclosure only: nothing here binds a policy decision.
//!
//! ## The rule
//!
//! A position's exposure contribution is signed: credit positive, debt
//! negative. Net WITHIN a `(protocol, chain)` deployment — freely, including
//! across markets of one protocol, because if the deployment's code fails
//! every market fails with it. **Never net across chains**: Aave-mainnet and
//! Aave-Base fail independently, so being a net borrower on one does not
//! offset supply on the other. The cross-chain protocol aggregate is
//! therefore `Σ_chains max(0, deployment_net)` — floor each deployment first,
//! then sum.
//!
//! Netting within a deployment makes $10 supplied, $5 borrowed and $5
//! re-supplied read as $10 of exposure rather than $15. Flooring per chain
//! before summing keeps deployments from cancelling each other out.
//!
//! ## Understatement is never silent
//!
//! Every operation here can only make a number smaller than the gross, so a
//! group containing a member whose exposure could not be valued is
//! `unverifiable`, by name, and reports no net at all.
//!
//! ## Units
//!
//! Per-safe groups do exact `U256` arithmetic in that safe's accounting-
//! currency raw units. The global layer works in the HUMANIZED strings
//! instead: rendering already divided out each safe's decimals, so humanized
//! values are directly comparable between safes that share a currency, and
//! the raw ones are not. See `CurrencyBasis`.

use std::collections::BTreeMap;

use alloy::primitives::U256;
use serde::{Deserialize, Serialize};

use super::{PositionEntry, Signed, humanize_u256};

/// The `protocol` key for positions no rootfile action claims; no venue
/// name is invented for these — see `PositionEntry::protocol`.
pub const UNKNOWN_PROTOCOL: &str = "unknown";

/// What every "we could not measure this" field carries, so a consumer can
/// compare against a constant instead of pattern-matching prose. Same
/// convention as `Guardrails::root`.
pub const UNVERIFIABLE: &str = "unverifiable";

/// The working precision for cross-safe arithmetic. Humanized accounting
/// values are re-parsed at this scale; 18 covers every accounting currency in
/// use and any that renders more than 18 fractional digits is refused rather
/// than rounded.
pub const GLOBAL_SCALE: u8 = 18;

/// Leverage 1.00 in the 2-decimal fixed-point `leverage()` emits — an
/// unlevered deposit. A `max_group_leverage` below this would deny pure
/// collateral, so validation refuses it.
pub const LEVERAGE_ONE: alloy::primitives::U256 =
    alloy::primitives::U256::from_limbs([100, 0, 0, 0]);

/// One `(protocol, chain)` deployment — the netting group.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExposureGroup {
    pub protocol: String,
    pub chain: String,
    /// Σ of positive contributions, humanized. Over VALUED members only —
    /// `unvalued_members` states the denominator.
    pub gross_credit: String,
    /// Σ of |negative contributions|, humanized.
    pub gross_debt: String,
    /// `gross_credit − gross_debt`, humanized and signed — or `UNVERIFIABLE`.
    pub net: String,
    /// `max(0, net)` — this deployment's contribution to its protocol's
    /// cross-chain aggregate. `UNVERIFIABLE` when `net` is.
    pub net_floored: String,
    /// `gross_credit ÷ net`, 2dp — the leverage observable. Absent when
    /// net ≤ 0 (undefined) or the group is unverifiable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leverage: Option<String>,
    /// How many positions are in the group, valued or not.
    pub members: usize,
    /// Position ids with no accounting-currency value. Non-empty ⇒ `net` is
    /// `UNVERIFIABLE`, and these are the reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unvalued_members: Vec<String>,
}

impl ExposureGroup {
    pub fn is_unverifiable(&self) -> bool {
        !self.unvalued_members.is_empty()
    }
}

/// Group a machine's positions into `(protocol, chain)` deployments.
///
/// `chain` is the machine's chain: every position in one snapshot lives on it,
/// which is precisely why grouping per machine can never accidentally net
/// across chains. The cross-chain step happens in `roll_up`, after flooring.
pub fn group_positions(
    positions: &[PositionEntry],
    chain: &str,
    decimals: u8,
) -> Vec<ExposureGroup> {
    let mut by_key: BTreeMap<&str, Vec<&PositionEntry>> = BTreeMap::new();
    for p in positions {
        let key = p.protocol.as_deref().unwrap_or(UNKNOWN_PROTOCOL);
        by_key.entry(key).or_default().push(p);
    }

    by_key
        .into_iter()
        .map(|(protocol, members)| {
            let mut gross_credit = U256::ZERO;
            let mut gross_debt = U256::ZERO;
            let mut unvalued: Vec<String> = Vec::new();
            for m in &members {
                match m.exposure_raw {
                    Some(e) if e.is_negative() => gross_debt += e.abs(),
                    Some(e) => gross_credit += e.abs(),
                    None => unvalued.push(m.position_id.clone()),
                }
            }
            let net = Signed::from_credit_debt(gross_credit, gross_debt);
            let verifiable = unvalued.is_empty();
            ExposureGroup {
                protocol: protocol.to_string(),
                chain: chain.to_string(),
                gross_credit: humanize_u256(gross_credit, decimals),
                gross_debt: humanize_u256(gross_debt, decimals),
                net: if verifiable {
                    net.humanize(decimals)
                } else {
                    UNVERIFIABLE.into()
                },
                net_floored: if verifiable {
                    humanize_u256(net.floored(), decimals)
                } else {
                    UNVERIFIABLE.into()
                },
                leverage: verifiable.then(|| leverage(gross_credit, net)).flatten(),
                members: members.len(),
                unvalued_members: unvalued,
            }
        })
        .collect()
}

/// `gross_credit ÷ net` to 2dp. `None` when net ≤ 0: leverage against a
/// non-positive net is undefined, not a large number.
fn leverage(gross_credit: U256, net: Signed) -> Option<String> {
    if !net.is_positive() {
        return None;
    }
    let hundredths = gross_credit * U256::from(100u64) / net.abs();
    Some(humanize_u256(hundredths, 2))
}

// ─────────────────────────── global roll-up ───────────────────────────

/// Whether the safes' NAVs are addable at all, and on what basis.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CurrencyBasis {
    /// The shared accounting-currency symbol, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Set when the safes do NOT share a currency; the sum is refused rather
    /// than silently mixing units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<String>,
    /// Every safe's currency, always listed — the denominator of the claim.
    pub per_safe: Vec<(String, String)>,
    /// How the addition is performed, stated rather than assumed.
    pub basis: &'static str,
}

pub const BASIS_NOTE: &str = "summed over HUMANIZED accounting values at 18dp: rendering already divided out each safe's \
     token decimals, so same-currency safes are directly comparable regardless of whether their \
     accounting token uses 6 or 18 decimals";

/// A bridge send that could be counted in two safes' NAV at once.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AtRiskOp {
    pub op_id: String,
    /// The safe whose NAV currently carries the in-flight credit.
    pub from_safe: String,
    /// The safe that will report the funds as real balances once they land.
    pub to_safe: String,
    pub dest_chain: String,
    pub state: String,
    pub token: String,
    pub amount_raw: String,
    /// The op's accounting-currency value, when the read was live enough to
    /// price it. `None` on a cache-served doc (no chain reads there) — and a
    /// `None` here is what makes the conservative NAV unverifiable, because an
    /// unbounded double-count cannot be subtracted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_raw: Option<Signed>,
    /// The funds have arrived and Orbit is still matching the arrival. For wording only.
    #[serde(skip)]
    pub arrived: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DoubleCountRisk {
    /// Humanized total of the at-risk ops, or `UNVERIFIABLE`.
    pub amount: String,
    pub ops: Vec<AtRiskOp>,
    pub note: &'static str,
}

pub const DOUBLE_COUNT_NOTE: &str = "in-flight value is credited to the SENDING safe's NAV until its bridge op reaches a terminal \
     state. When the destination is another safe in this sum, the same funds appear twice for the \
     window between the destination crediting them as balances and the resolver observing the \
     fill. `conservative` excludes this; `amount` does not.";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GlobalNav {
    /// Σ of every safe's NAV as each safe reports it, humanized and signed.
    /// `UNVERIFIABLE` when the currency rule refuses the sum.
    pub amount: String,
    /// `amount` minus the double-count-at-risk in-flight value, and minus
    /// what has already arrived anywhere else — the tighter
    /// reading, which any cap dividing by NAV must use (where a larger NAV
    /// would permit more, take the smaller number).
    ///
    /// This is the on-chain (EVM) sum. When the answer's headline `amount`
    /// folds in Hyperliquid (`sleeves::apply_headline`), this figure is not
    /// widened; the answer says so in `nav.conservative_scope`.
    pub conservative: String,
    pub in_flight_double_count_risk: DoubleCountRisk,
    pub per_safe: Vec<SafeNav>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SafeNav {
    pub safe: String,
    pub chain: String,
    pub nav: String,
    pub currency: String,
    pub block: u64,
    pub data_age_seconds: i64,
}

/// `Σ_chains max(0, deployment_net)` for one protocol.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProtocolAggregate {
    pub protocol: String,
    /// The floored sum, humanized — or `UNVERIFIABLE` if any deployment of
    /// this protocol is.
    pub exposure: String,
    /// Deployments summed, in `chain:net_floored` form — so a reader can see
    /// which chain contributed what without re-deriving it.
    pub deployments: Vec<String>,
    /// Chains whose net was negative and therefore contributed 0. Listed
    /// because "contributed nothing" and "has no position" are different
    /// facts and only one of them is a hedge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floored_chains: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GlobalExposure {
    pub currency: CurrencyBasis,
    pub nav: GlobalNav,
    /// Every `(protocol, chain)` deployment across all safes.
    pub deployments: Vec<ExposureGroup>,
    /// The cross-chain aggregate per protocol — the 4×-Aave observable.
    pub protocols: Vec<ProtocolAggregate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// What governs the fleet as a fleet; `None` when nothing does (every
    /// per-chain fleet and any mixed one). Passed in, since this module is
    /// pure arithmetic with no registry to ask. See `enforced`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub governance: Option<crate::governance::GovernanceStamp>,
    /// Deprecated alias, derived from `governance`; never assigned directly.
    pub enforced: bool,
}

/// The per-safe inputs the roll-up needs. Deliberately a narrow struct rather
/// than the whole `PortfolioDoc`, so the arithmetic is testable without
/// constructing a document.
pub struct SafeInput<'a> {
    pub safe: &'a str,
    pub chain: &'a str,
    pub chain_id: Option<u64>,
    pub nav: &'a str,
    pub currency: &'a str,
    /// This safe's accounting decimals — the scale its RAW figures use. Needed
    /// only to lift per-op in-flight values into the shared humanized basis;
    /// `None` makes the double-count bound refuse rather than subtract a
    /// number at the wrong scale.
    pub decimals: Option<u8>,
    pub block: u64,
    pub data_age_seconds: i64,
    pub groups: &'a [ExposureGroup],
    pub in_flight: &'a [super::InFlightBridge],
}

/// Sum across safes: global NAV, the double-count bound, and the per-protocol
/// cross-chain aggregate.
pub fn roll_up(
    safes: &[SafeInput<'_>],
    governance: Option<crate::governance::GovernanceStamp>,
) -> GlobalExposure {
    let mut warnings: Vec<String> = Vec::new();

    // ── Currency rule: same symbol or no sum at all ──────────────────────
    let per_safe_ccy: Vec<(String, String)> = safes
        .iter()
        .map(|s| (s.safe.to_string(), s.currency.to_string()))
        .collect();
    let distinct: std::collections::BTreeSet<&str> = safes.iter().map(|s| s.currency).collect();
    let common = match distinct.len() {
        0 | 1 => distinct.iter().next().map(|c| c.to_string()),
        _ => None,
    };
    let ccy_unverifiable = common.is_none().then(|| {
        format!(
            "safes account in different currencies ({}) — a global sum would mix units; no \
             cross-currency conversion is applied, and none is guessed",
            distinct.into_iter().collect::<Vec<_>>().join(", ")
        )
    });
    let currency = CurrencyBasis {
        currency: common.clone(),
        unverifiable: ccy_unverifiable.clone(),
        per_safe: per_safe_ccy,
        basis: BASIS_NOTE,
    };
    let summable = ccy_unverifiable.is_none();

    // ── Global NAV ──────────────────────────────────────────────────────
    let mut nav_sum = Signed::ZERO;
    let mut nav_ok = summable;
    for s in safes {
        match Signed::parse_humanized(s.nav, GLOBAL_SCALE) {
            Ok(v) => nav_sum = nav_sum + v,
            Err(e) => {
                nav_ok = false;
                warnings.push(format!(
                    "safe {} NAV `{}` not addable at {}dp ({}); global NAV unverifiable",
                    s.safe, s.nav, GLOBAL_SCALE, e
                ));
            }
        }
    }

    // ── The double-count window ─────────────────────────────────────────
    // An in-flight op is at risk only when its DESTINATION is another safe in
    // this very sum: if the funds land somewhere we do not report, no second
    // count exists. Matched on chain id, not chain name, so "mainnet" and
    // "ethereum" cannot silently miss each other.
    let by_chain_id: BTreeMap<u64, &str> = safes
        .iter()
        .filter_map(|s| s.chain_id.map(|id| (id, s.safe)))
        .collect();
    for s in safes {
        if s.chain_id.is_none() {
            warnings.push(format!(
                "safe {} runs on chain `{}` with no known chain id; in-flight sends INTO it \
                 cannot be checked for double counting",
                s.safe, s.chain
            ));
        }
    }
    // Each op's value is RAW at its own safe's decimals; the global basis is
    // humanized. Lifting one into the other through the render is the only
    // conversion done here — subtracting a 6-decimal raw figure from an
    // 18-decimal sum is exactly the silent unit mix the currency rule exists
    // to prevent, one level down.
    let mut at_risk: Vec<AtRiskOp> = Vec::new();
    let mut converted: Vec<Option<Signed>> = Vec::new();
    // Funds that arrived outside this sum have left it, although the sender's
    // total credits them until the arrival is matched.
    let mut arrived_elsewhere: Vec<(&str, Option<Signed>)> = Vec::new();
    for s in safes {
        for b in s.in_flight {
            // The sender credits nothing for it any more, so there is nothing to count twice.
            // Unless the reading summed here is older than the one that holds the money: then
            // it goes back into the total, and stays out of the cautious one.
            if let Some(there) = &b.counted_there {
                if safes
                    .iter()
                    .any(|d| d.safe == there.machine && d.block < there.block)
                {
                    let value = s.decimals.and_then(|d| {
                        Signed::parse_humanized(&there.value.humanize(d), GLOBAL_SCALE).ok()
                    });
                    match value {
                        Some(v) => nav_sum = nav_sum + v,
                        None => nav_ok = false,
                    }
                    arrived_elsewhere.push((b.op_id.as_str(), value));
                }
                continue;
            }
            // A send to our own chain is not a cross-safe double count.
            let dest_safe = by_chain_id
                .get(&b.dest_chain_id)
                .filter(|dest| **dest != s.safe);
            if dest_safe.is_none() && !b.arrived {
                continue;
            }
            // A zero value on a transfer that carries an amount (no send
            // proof yet, or sent after the sender's saved reading) bounds
            // nothing — its funds may be in both safes' totals, or, once
            // arrived elsewhere, still in the sender's older balances.
            let zero_with_amount = b.value_raw.is_some_and(|v| v.is_zero())
                && b.amount_raw
                    .parse::<alloy::primitives::U256>()
                    .map_or(true, |a| !a.is_zero());
            let value = match (b.value_raw, s.decimals) {
                (Some(_), _) if zero_with_amount => None,
                (Some(v), Some(d)) => Signed::parse_humanized(&v.humanize(d), GLOBAL_SCALE).ok(),
                _ => None,
            };
            let Some(dest_safe) = dest_safe else {
                arrived_elsewhere.push((b.op_id.as_str(), value));
                continue;
            };
            converted.push(value);
            at_risk.push(AtRiskOp {
                op_id: b.op_id.clone(),
                from_safe: s.safe.to_string(),
                to_safe: dest_safe.to_string(),
                dest_chain: b.dest_chain.clone(),
                state: b.state.clone(),
                token: b.token.clone(),
                amount_raw: b.amount_raw.clone(),
                value_raw: b.value_raw,
                arrived: b.arrived,
            });
        }
    }

    // The bound is only a bound if EVERY at-risk op converts. One that does
    // not makes the subtraction a guess, so the conservative figure refuses
    // instead of under-subtracting.
    let unbounded: Vec<&AtRiskOp> = at_risk
        .iter()
        .zip(&converted)
        .filter(|(_, c)| c.is_none())
        .map(|(o, _)| o)
        .collect();
    let risk_amount = if at_risk.is_empty() {
        Some(Signed::ZERO)
    } else if unbounded.is_empty() && summable {
        Some(Signed::sum(converted.iter().flatten().copied()))
    } else {
        None
    };
    if !unbounded.is_empty() {
        warnings.push(format!(
            "{} in-flight op(s) could not be valued in the common basis ({}); the double-count \
             exposure is unbounded, so the conservative global NAV is unverifiable — re-read with \
             fresh=true, which prices in-flight sends",
            unbounded.len(),
            unbounded
                .iter()
                .map(|o| o.op_id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    // Kept apart from the double-count risk, whose ops the owner page reads as
    // transfers into a counted wallet.
    let arrived_amount = summable
        .then(|| {
            arrived_elsewhere
                .iter()
                .try_fold(Signed::ZERO, |sum, (_, v)| v.map(|v| sum + v))
        })
        .flatten();
    let arrived_unvalued: Vec<&str> = arrived_elsewhere
        .iter()
        .filter(|(_, v)| v.is_none())
        .map(|(op, _)| *op)
        .collect();
    if !arrived_unvalued.is_empty() {
        warnings.push(format!(
            "{} arrived transfer(s) could not be valued in the common basis ({}); the \
             conservative global NAV is unverifiable — re-read with fresh=true",
            arrived_unvalued.len(),
            arrived_unvalued.join(", ")
        ));
    }

    let risk_humanized = risk_amount.map(|r| r.humanize(GLOBAL_SCALE));
    let nav = GlobalNav {
        amount: if nav_ok {
            nav_sum.humanize(GLOBAL_SCALE)
        } else {
            UNVERIFIABLE.into()
        },
        conservative: match (nav_ok, risk_amount, arrived_amount) {
            (true, Some(r), Some(a)) => (nav_sum - r - a).humanize(GLOBAL_SCALE),
            _ => UNVERIFIABLE.into(),
        },
        in_flight_double_count_risk: DoubleCountRisk {
            amount: risk_humanized.unwrap_or_else(|| UNVERIFIABLE.into()),
            ops: at_risk,
            note: DOUBLE_COUNT_NOTE,
        },
        per_safe: safes
            .iter()
            .map(|s| SafeNav {
                safe: s.safe.to_string(),
                chain: s.chain.to_string(),
                nav: s.nav.to_string(),
                currency: s.currency.to_string(),
                block: s.block,
                data_age_seconds: s.data_age_seconds,
            })
            .collect(),
    };

    // ── Per-protocol cross-chain aggregate ──────────────────────────────
    let deployments: Vec<ExposureGroup> = safes
        .iter()
        .flat_map(|s| s.groups.iter().cloned())
        .collect();
    let mut by_protocol: BTreeMap<&str, Vec<&ExposureGroup>> = BTreeMap::new();
    for g in &deployments {
        by_protocol.entry(g.protocol.as_str()).or_default().push(g);
    }
    let protocols = by_protocol
        .into_iter()
        .map(|(protocol, groups)| {
            let mut total = Signed::ZERO;
            let mut ok = summable;
            let mut floored_chains = Vec::new();
            let mut detail = Vec::new();
            for g in &groups {
                detail.push(format!("{}:{}", g.chain, g.net_floored));
                if g.is_unverifiable() {
                    ok = false;
                    continue;
                }
                // FLOOR FIRST, then sum — never the other way round, or a
                // net borrower on one chain would cancel real supply on
                // another and hide the aggregate this cap exists to see.
                match Signed::parse_humanized(&g.net_floored, GLOBAL_SCALE) {
                    Ok(v) => total = total + v,
                    Err(_) => ok = false,
                }
                if Signed::parse_humanized(&g.net, GLOBAL_SCALE)
                    .map(|n| n.is_negative())
                    .unwrap_or(false)
                {
                    floored_chains.push(g.chain.clone());
                }
            }
            ProtocolAggregate {
                protocol: protocol.to_string(),
                exposure: if ok {
                    total.humanize(GLOBAL_SCALE)
                } else {
                    UNVERIFIABLE.into()
                },
                deployments: detail,
                floored_chains,
            }
        })
        .collect();

    GlobalExposure {
        currency,
        nav,
        deployments,
        protocols,
        warnings,
        // The alias is derived from the governance stamp.
        enforced: governance.is_some(),
        governance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portfolio::{InFlightBridge, VALUATION_ACCOUNTING, VALUATION_UNPRICED};

    /// Real identities from the shipped `mainnet_rootfile.toml`: the position
    /// ids and the `aavev3` protocol key are from a live root — real shapes
    /// over invented ones.
    const AAVE_USDC_POS: &str = "190354774460700706313461980309120708444";
    const AAVE_WEETH_POS: &str = "195438605657185122617495451216699150633";

    fn pos(id: &str, protocol: Option<&str>, raw: i64) -> PositionEntry {
        let abs = U256::from(raw.unsigned_abs());
        PositionEntry {
            display: Default::default(),
            position_id: id.into(),
            label: "aavev3.account.USDC".into(),
            description: "d".into(),
            value: humanize_u256(abs, 6),
            unit: None,
            valuation_source: VALUATION_ACCOUNTING.into(),
            is_debt: raw < 0,
            group_id: "0".into(),
            last_accounted_block: 1,
            exposure_raw: Some(Signed::with_is_debt(abs, raw < 0)),
            protocol: protocol.map(String::from),
        }
    }

    fn unpriced(id: &str, protocol: Option<&str>) -> PositionEntry {
        PositionEntry {
            display: Default::default(),
            position_id: id.into(),
            label: "tracked:aEthUSDC".into(),
            description: "d".into(),
            value: "1.00".into(),
            unit: Some("aEthUSDC".into()),
            valuation_source: VALUATION_UNPRICED.into(),
            is_debt: false,
            group_id: "0".into(),
            last_accounted_block: 1,
            exposure_raw: None,
            protocol: protocol.map(String::from),
        }
    }

    fn bridge(op: &str, dest_chain_id: u64, value: Option<i64>) -> InFlightBridge {
        InFlightBridge {
            valuation_complete: None,
            op_id: op.into(),
            bridge: "across-v4".into(),
            dest_chain: "base".into(),
            dest_chain_id,
            token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
            amount_raw: "1000000".into(),
            state: "sent".into(),
            sent_unix: 1,
            tracking_gap: None,
            arrived: false,
            counted_there: None,
            value_raw: value.map(|v| Signed::credit(U256::from(v.unsigned_abs()))),
        }
    }

    /// The looping property: supply 10, borrow 5, re-supply 5 in one
    /// deployment ⇒ net 10, gross_credit 15, gross_debt 5.
    #[test]
    fn looping_nets_within_a_deployment() {
        let positions = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 10_000_000),
            pos("debt-leg", Some("aavev3"), -5_000_000),
            pos(AAVE_WEETH_POS, Some("aavev3"), 5_000_000),
        ];
        let g = group_positions(&positions, "mainnet", 6);
        assert_eq!(g.len(), 1, "one protocol, one chain, one group");
        assert_eq!(g[0].gross_credit, "15.00");
        assert_eq!(g[0].gross_debt, "5.00");
        assert_eq!(g[0].net, "10.00", "net is committed capital, not 15");
        assert_eq!(g[0].net_floored, "10.00");
        assert_eq!(g[0].leverage.as_deref(), Some("1.50"), "15 / 10");
        assert_eq!(g[0].members, 3);
    }

    /// A net-negative deployment contributes 0 to the aggregate, and
    /// its negative net stays visible.
    #[test]
    fn negative_net_floors_to_zero_but_stays_visible() {
        let positions = vec![
            pos("a", Some("aavev3"), 3_000_000),
            pos("b", Some("aavev3"), -8_000_000),
        ];
        let g = group_positions(&positions, "mainnet", 6);
        assert_eq!(g[0].net, "-5.00", "the hole is still reported");
        assert_eq!(g[0].net_floored, "0.00", "but it contributes nothing");
        assert_eq!(g[0].leverage, None, "leverage against a non-positive net");
    }

    /// One unvalued member makes the GROUP unverifiable and names
    /// the member. An understated net must be impossible to mistake for a
    /// measured one.
    #[test]
    fn an_unpriced_member_makes_the_group_unverifiable() {
        let positions = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 10_000_000),
            unpriced("stuck-position", Some("aavev3")),
        ];
        let g = group_positions(&positions, "mainnet", 6);
        assert_eq!(g[0].net, UNVERIFIABLE);
        assert_eq!(g[0].net_floored, UNVERIFIABLE);
        assert_eq!(g[0].leverage, None);
        assert_eq!(g[0].unvalued_members, vec!["stuck-position".to_string()]);
        assert!(g[0].is_unverifiable());
        // The valued half is still reported — the group says what it measured
        // and what it could not, rather than collapsing to nothing.
        assert_eq!(g[0].gross_credit, "10.00");
        assert_eq!(g[0].members, 2);
    }

    /// A position with no declared protocol is grouped as `unknown` — never
    /// merged into a named venue, because netting inside a group is free and
    /// a wrong merge would cancel real exposure.
    #[test]
    fn unknown_protocol_is_its_own_group() {
        let positions = vec![
            pos("a", Some("aavev3"), 10_000_000),
            pos("b", None, -4_000_000),
        ];
        let g = group_positions(&positions, "mainnet", 6);
        assert_eq!(g.len(), 2);
        let named = g.iter().find(|x| x.protocol == "aavev3").unwrap();
        let unk = g.iter().find(|x| x.protocol == UNKNOWN_PROTOCOL).unwrap();
        assert_eq!(named.net, "10.00", "the debt must NOT net against aavev3");
        assert_eq!(unk.net, "-4.00");
    }

    fn safe_input<'a>(
        safe: &'a str,
        chain: &'a str,
        chain_id: u64,
        nav: &'a str,
        currency: &'a str,
        groups: &'a [ExposureGroup],
        in_flight: &'a [InFlightBridge],
    ) -> SafeInput<'a> {
        SafeInput {
            safe,
            chain,
            chain_id: Some(chain_id),
            nav,
            currency,
            decimals: Some(6),
            block: 1,
            data_age_seconds: 0,
            groups,
            in_flight,
        }
    }

    /// Never net across chains. Debt on mainnet, credit on Base,
    /// same protocol ⇒ the aggregate is Base's floored net, untouched by
    /// mainnet's hole.
    #[test]
    fn protocol_aggregate_never_nets_across_chains() {
        let mainnet = group_positions(&[pos("a", Some("aavev3"), -6_000_000)], "mainnet", 6);
        let base = group_positions(&[pos("b", Some("aavev3"), 9_000_000)], "base", 6);
        assert_eq!(mainnet[0].net, "-6.00");
        assert_eq!(mainnet[0].net_floored, "0.00");

        let out = roll_up(
            &[
                safe_input("m", "mainnet", 1, "-6.00", "USDC", &mainnet, &[]),
                safe_input("b", "base", 8453, "9.00", "USDC", &base, &[]),
            ],
            None,
        );
        let aave = out
            .protocols
            .iter()
            .find(|p| p.protocol == "aavev3")
            .unwrap();
        assert_eq!(
            aave.exposure, "9.00",
            "floor each chain FIRST: -6 must not cancel +9 down to 3"
        );
        assert_eq!(aave.floored_chains, vec!["mainnet".to_string()]);
        // ...and the global NAV, which IS a signed sum, does net: 9 - 6 = 3.
        assert_eq!(out.nav.amount, "3.00");
        assert!(!out.enforced, "stage 1 discloses, it does not enforce");
    }

    /// The double-count window. An op bridging INTO another safe in
    /// the sum is at risk; one bridging out to a chain we do not report is
    /// not.
    #[test]
    fn only_sends_into_a_summed_safe_are_double_count_risk() {
        let inside = [bridge("op-inside", 8453, Some(2_000_000))];
        let outside = [bridge("op-outside", 42161, Some(9_000_000))]; // arbitrum: no safe
        let out = roll_up(
            &[
                safe_input("m", "mainnet", 1, "10.00", "USDC", &[], &inside),
                safe_input("b", "base", 8453, "5.00", "USDC", &[], &outside),
            ],
            None,
        );
        let risk = &out.nav.in_flight_double_count_risk;
        assert_eq!(risk.ops.len(), 1, "only the send into a summed safe");
        assert_eq!(risk.ops[0].op_id, "op-inside");
        assert_eq!(risk.ops[0].from_safe, "m");
        assert_eq!(risk.ops[0].to_safe, "b");
        assert_eq!(out.nav.amount, "15.00");
        assert_eq!(
            out.nav.conservative, "13.00",
            "the tighter reading excludes the 2.00 that may already be counted at the destination"
        );
    }

    /// An unpriced at-risk op leaves the double count unbounded, so the
    /// conservative figure refuses instead of subtracting a guess. The plain
    /// sum still reports.
    #[test]
    fn an_unpriced_at_risk_op_makes_conservative_unverifiable() {
        let inflight = [bridge("op-1", 8453, None)];
        let out = roll_up(
            &[
                safe_input("m", "mainnet", 1, "10.00", "USDC", &[], &inflight),
                safe_input("b", "base", 8453, "5.00", "USDC", &[], &[]),
            ],
            None,
        );
        assert_eq!(out.nav.amount, "15.00");
        assert_eq!(out.nav.conservative, UNVERIFIABLE);
        assert_eq!(out.nav.in_flight_double_count_risk.amount, UNVERIFIABLE);
        assert!(out.warnings.iter().any(|w| w.contains("op-1")));
    }

    /// The common-currency rule. Different symbols ⇒ no sum at all, with the
    /// reason — never a silent unit mix.
    #[test]
    fn different_currencies_refuse_the_sum() {
        let out = roll_up(
            &[
                safe_input("m", "mainnet", 1, "10.00", "USDC", &[], &[]),
                safe_input("b", "base", 8453, "5.00", "WETH", &[], &[]),
            ],
            None,
        );
        assert_eq!(out.nav.amount, UNVERIFIABLE);
        assert_eq!(out.nav.conservative, UNVERIFIABLE);
        let reason = out.currency.unverifiable.as_deref().unwrap();
        assert!(
            reason.contains("USDC") && reason.contains("WETH"),
            "{reason}"
        );
        assert_eq!(out.currency.per_safe.len(), 2, "denominator always stated");
    }

    /// Same currency, different underlying token decimals: the humanized
    /// values are already normalized by rendering, so they add — and the
    /// basis says so rather than leaving a reader to assume it.
    #[test]
    fn same_currency_different_decimals_adds_on_the_humanized_basis() {
        // "10.00" produced at 6dp and "5.50" produced at 18dp are both plain
        // accounting units by the time they are rendered.
        let out = roll_up(
            &[
                safe_input("six", "mainnet", 1, "10.00", "USDC", &[], &[]),
                safe_input("eighteen", "base", 8453, "5.50", "USDC", &[], &[]),
            ],
            None,
        );
        assert_eq!(out.nav.amount, "15.50");
        assert_eq!(out.currency.currency.as_deref(), Some("USDC"));
        assert!(out.currency.basis.contains("6 or 18 decimals"));
    }

    /// A negative safe NAV must survive the roll-up as negative — the same
    /// defect as the policy read path, one layer up.
    #[test]
    fn a_negative_safe_nav_subtracts() {
        let out = roll_up(
            &[
                safe_input("m", "mainnet", 1, "-4.00", "USDC", &[], &[]),
                safe_input("b", "base", 8453, "10.00", "USDC", &[], &[]),
            ],
            None,
        );
        assert_eq!(out.nav.amount, "6.00");
    }

    /// Netting is computable from a snapshot with no chain read. The positions go through the exact
    /// `positions_json` serialize/deserialize the indexer performs, and the
    /// groups are derived on the far side.
    #[tokio::test]
    async fn netting_survives_the_persistence_boundary() {
        let positions = vec![
            pos(AAVE_USDC_POS, Some("aavev3"), 10_000_000),
            pos("debt-leg", Some("aavev3"), -5_000_000),
            pos(AAVE_WEETH_POS, Some("aavev3"), 5_000_000),
            unpriced("no-feed", Some("morpho")),
        ];

        let positions_json = serde_json::to_string(&positions).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("t.db")).unwrap();
        store
            .insert_snapshot(&crate::indexer::SnapshotRow {
                machine: "mini".into(),
                block: 1,
                ts_unix: 1,
                nav: "10.00".into(),
                nav_currency: "USDC".into(),
                positions_json,
                balances_json: "[]".into(),
                guardrails_json: "{}".into(),
                warnings_json: "[]".into(),
                nav_decimals: Some(6),
            })
            .unwrap();

        let row = store.latest_snapshot("mini").unwrap().unwrap();
        let decimals = row.nav_decimals.expect("decimals persisted alongside");
        let back: Vec<PositionEntry> = serde_json::from_str(&row.positions_json).unwrap();
        let groups = group_positions(&back, "mainnet", decimals);

        let aave = groups.iter().find(|g| g.protocol == "aavev3").unwrap();
        assert_eq!(aave.net, "10.00", "the loop nets to 10 out of storage too");
        assert_eq!(aave.gross_credit, "15.00");
        assert_eq!(aave.gross_debt, "5.00");
        // The sign is what has to survive: a debt leg read back as credit
        // would silently turn this into 15.
        assert!(
            back.iter()
                .any(|p| p.exposure_raw.map(|e| e.is_negative()).unwrap_or(false)),
            "the debt leg must come back NEGATIVE, not as a magnitude + flag"
        );
        // And `None` must survive as `None`, not default to zero.
        let morpho = groups.iter().find(|g| g.protocol == "morpho").unwrap();
        assert_eq!(morpho.net, UNVERIFIABLE);
        assert_eq!(morpho.unvalued_members, vec!["no-feed".to_string()]);
    }

    /// The protocol key is read off a SHIPPED artifact, not invented here.
    /// `mainnet_rootfile.toml` mirrors a live root; its accounting
    /// actions are what `refresh_snapshot` turns into positions, and their
    /// `protocol` field is the group key everything above depends on.
    #[tokio::test]
    async fn the_protocol_key_comes_from_the_shipped_rootfile() {
        let lib =
            crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/mainnet_rootfile.toml"
                )
                .into(),
            ))
            .await
            .expect("the shipped mainnet rootfile loads");

        let accounting: Vec<_> = lib
            .iter()
            .filter(|a| a.kind == crate::instructions::library::ActionKind::Accounting)
            .collect();
        assert!(!accounting.is_empty(), "the fixture must have positions");

        // Build the positions the same way `refresh_snapshot` does, then group.
        let positions: Vec<PositionEntry> = accounting
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let mut p = pos(
                    &a.instruction.position_id.to_string(),
                    Some(&a.protocol),
                    (i as i64 + 1) * 1_000_000,
                );
                p.is_debt = a.instruction.is_debt;
                p.exposure_raw = Some(Signed::with_is_debt(
                    U256::from(((i as u64) + 1) * 1_000_000),
                    a.instruction.is_debt,
                ));
                p
            })
            .collect();
        let groups = group_positions(&positions, "mainnet", 6);

        assert_eq!(
            groups.len(),
            1,
            "every accounting action in this root is one venue: {:?}",
            groups.iter().map(|g| &g.protocol).collect::<Vec<_>>()
        );
        assert_eq!(groups[0].protocol, "aavev3");
        assert_eq!(groups[0].members, accounting.len());
        // This root declares no debt leg (every `is_debt` is false), so the
        // netting arithmetic above is exercised against a constructed debt
        // sibling.
        assert_eq!(
            groups[0].gross_debt, "0.00",
            "if a shipped root ever gains a debt leg, this assertion should be \
             the thing that notices"
        );
    }

    /// A group whose members cannot all be valued poisons only its own
    /// protocol's aggregate, not every protocol's.
    #[test]
    fn unverifiable_group_poisons_only_its_own_protocol() {
        let aave = group_positions(
            &[
                pos("a", Some("aavev3"), 10_000_000),
                unpriced("x", Some("aavev3")),
            ],
            "mainnet",
            6,
        );
        let morpho = group_positions(&[pos("b", Some("morpho"), 7_000_000)], "mainnet", 6);
        let all: Vec<ExposureGroup> = aave.into_iter().chain(morpho).collect();
        let out = roll_up(
            &[safe_input("m", "mainnet", 1, "17.00", "USDC", &all, &[])],
            None,
        );
        let a = out
            .protocols
            .iter()
            .find(|p| p.protocol == "aavev3")
            .unwrap();
        let m = out
            .protocols
            .iter()
            .find(|p| p.protocol == "morpho")
            .unwrap();
        assert_eq!(a.exposure, UNVERIFIABLE);
        assert_eq!(m.exposure, "7.00");
    }
}
