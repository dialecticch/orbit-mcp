//! G1 runtime: which schema a fleet is on, the global spend counter, and the
//! provenance of the global denominator.
//!
//! ## Atomicity is structural
//!
//! G1 is one artifact with one activation: the fleet's schema is a property
//! of a single file's existence and validity, so it flips in one `rename(2)`
//! and rollback is a single removal. Per-chain mandate files are not deleted,
//! only not consulted while G1 is active.
//!
//! The residual risk is coverage: a G1 document that governs only some
//! configured safes would split the fleet. That is refused at activation
//! (`coverage_gap`) and again at evaluation (`SchemaState::Mixed`), because a
//! safe can be added to config after the document was signed.

use std::collections::BTreeMap;

use alloy::primitives::U256;

use crate::policy::global::GlobalMandate;

/// Which mandate schema the configured fleet is on.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaState {
    /// No G1 document — every safe evaluates its own per-chain mandate.
    PerChain,
    /// A valid G1 document covering every configured safe.
    Global,
    /// SOME safes covered, some not. Evaluation refuses: the denominators
    /// disagree between chains, so a per-chain safe and a G1 safe would be
    /// enforcing different risk statements against the same portfolio.
    Mixed {
        on_global: Vec<String>,
        on_per_chain: Vec<String>,
    },
}

impl SchemaState {
    /// Resolve from the configured safes and the G1 document, if any.
    pub fn resolve(configured: &[String], g1: Option<&GlobalMandate>) -> Self {
        let Some(g) = g1 else {
            return SchemaState::PerChain;
        };
        let (on_global, on_per_chain): (Vec<String>, Vec<String>) = configured
            .iter()
            .cloned()
            // Exact, on the canonical view.
            .partition(|s| names_safe(g, s));
        if on_per_chain.is_empty() {
            SchemaState::Global
        } else {
            SchemaState::Mixed {
                on_global,
                on_per_chain,
            }
        }
    }

    /// The refusal a mixed fleet produces, naming which safe is on which
    /// schema and both ways out.
    pub fn mixed_refusal(&self) -> Option<String> {
        let SchemaState::Mixed {
            on_global: _,
            on_per_chain,
        } = self
        else {
            return None;
        };
        // Plain words and the one fix. Exits still run on a mixed fleet
        // (`pipeline::mixed_fleet_permits`).
        Some(format!(
            "Your signed limits don't include every wallet yet ({}), so only withdrawals \
             and exits can run. Nothing was sent. Sign limits that include the new wallet, \
             then try again.",
            on_per_chain.join(", "),
        ))
    }
}

/// The refusal for a Safe the active G1 document does not name while the
/// fleet is otherwise on G1 (a Safe added to config whose setup has not
/// started). It has no permissions yet, so an action is refused rather than
/// evaluated under limits that never named it.
pub fn uncovered_refusal() -> String {
    "This wallet isn't in your signed limits yet, so nothing was sent. Sign limits that \
     include the new wallet, then try again."
        .to_string()
}

/// Whether the G1 document names `machine`, a configured key. Exact, on the
/// registry's canonical view: a key the rename did not reach (configured keys
/// that collide under `same_safe`) is not named.
pub fn names_safe(g: &GlobalMandate, machine: &str) -> bool {
    g.mandate.safes.iter().any(|x| x == machine)
}

/// Why the fleet's 24 h spend is incomplete when the signed limits still name
/// a Safe this computer no longer has in config and whose spend can't be read
/// from the ledger at a known scale. The global caps fail closed on increases
/// until limits are signed without it.
pub const REMOVED_SAFE_STILL_SIGNED: &str = "Your signed limits still include a wallet this \
     computer no longer has; sign limits without it to continue.";

/// Coverage check at activation time.
pub fn coverage_gap(configured: &[String], g1: &GlobalMandate) -> Option<String> {
    let missing: Vec<&String> = configured
        .iter()
        // Exact, on the canonical view.
        .filter(|s| !names_safe(g1, s))
        .collect();
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "refusing to activate: this G1 mandate names {:?} but Orbit also has [{}] configured. \
         Activating it would leave those safes on the per-chain schema while the rest moved to \
         global — the split this schema exists to prevent. Add them to `mandate.safes` (or \
         remove them from config) and re-sign.",
        g1.mandate.safes,
        missing
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// The reserved proposal key for a G1 document.
///
/// Proposals are stored per machine but a G1 document governs several, so it
/// gets a key no safe can have: `[safes.*]` names come from TOML table keys
/// and cannot contain `*`.
pub const GLOBAL_PROPOSAL_KEY: &str = "*global*";

/// A hand-placed `global.toml` stays valid and is labelled UNSIGNED wherever
/// it governs.
///
/// File-only adoption is a documented route, and anyone who can write
/// `<state>/mandates/global.toml` already owns the state directory; a mandate
/// constrains the agent, not the operator. Provenance is recorded instead: a
/// document activated through the signed flow carries its signer, one placed
/// by hand reports `unsigned (hand-placed)`. The signed proposal flow is the
/// supported path.
pub const UNSIGNED_PROVENANCE: &str = "unsigned (hand-placed) — the supported path is \
     propose_global_mandate + owner signature; this document was written directly to the state \
     directory, which is legitimate but unattested";

// ─────────────────────────── global spend counter ───────────────────────────

/// One safe's 24h spend, as the per-chain counters already compute it.
#[derive(Debug, Clone, PartialEq)]
pub struct SafeSpend {
    pub safe: String,
    /// Raw units at that safe's accounting decimals.
    pub spent_24h_raw: U256,
    pub decimals: u8,
}

/// The global 24h deployment reading: a view over the per-safe rows, which
/// remain the source of truth.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalSpend {
    /// Humanized at the canonical global basis.
    pub spent_24h: String,
    pub per_safe: Vec<(String, String)>,
    /// Sends excluded as internal transfers — see `INTERNAL_BRIDGE_RULE`.
    pub excluded_internal: Vec<String>,
    /// Safes whose spend could NOT be converted to the global basis, one
    /// reason each (usually a missing accounting scale).
    ///
    /// Non-empty means `spent_24h` sums an incomplete set and understates; the
    /// consumer denies increases on it and never blocks an exit.
    pub unscalable: Vec<String>,
}

impl GlobalSpend {
    /// True when `spent_24h` is a sum over an incomplete set.
    pub fn is_incomplete(&self) -> bool {
        !self.unscalable.is_empty()
    }
}

/// An internal bridge between the portfolio's own safes does NOT consume
/// `daily_deployment` under the global counter.
///
/// `daily_deployment` measures capital deployed into risk, and an internal
/// transfer deploys none; counting it would charge the same capital twice.
/// The hop is still bounded by `per_tx`, cadence and the bridge's declared
/// loss-cap requirement, and is disclosed in the roll-up's
/// `in_flight_double_count_risk`.
///
/// "Internal" means the destination chain hosts a safe this document governs
/// (matched on chain id); a bridge to any other chain counts.
pub const INTERNAL_BRIDGE_RULE: &str = "internal bridge (destination is a safe this mandate governs) — not counted as \
     daily_deployment: moving capital between your own safes deploys nothing, and charging it \
     here would bill the same capital twice, once to move and once to deploy";

/// Aggregate per-safe spends into the global reading.
///
/// `internal_bridge_raw` is per-safe value already counted by that safe's
/// ledger which this rule removes. The per-safe rows are NOT rewritten.
pub fn aggregate_spend(
    per_safe: &[SafeSpend],
    internal_bridge_raw: &BTreeMap<String, (U256, Vec<String>)>,
    unscalable: Vec<String>,
) -> GlobalSpend {
    let scale = crate::portfolio::exposure::GLOBAL_SCALE;
    let mut total = crate::portfolio::Signed::ZERO;
    let mut rows = Vec::new();
    let mut excluded = Vec::new();

    for s in per_safe {
        let (internal, ops) = internal_bridge_raw
            .get(&s.safe)
            .cloned()
            .unwrap_or((U256::ZERO, Vec::new()));
        let net = s.spent_24h_raw.saturating_sub(internal);
        excluded.extend(ops);
        // Per-safe raw units differ; lift through the render, exactly as the
        // exposure roll-up does, so nothing crosses a unit boundary.
        let humanized = crate::portfolio::humanize_u256(net, s.decimals);
        rows.push((s.safe.clone(), humanized.clone()));
        if let Ok(v) = crate::portfolio::Signed::parse_humanized(&humanized, scale) {
            total = total + v;
        }
    }
    GlobalSpend {
        spent_24h: total.humanize(scale),
        per_safe: rows,
        excluded_internal: excluded,
        unscalable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::global::parse_global;

    fn g1(safes: &str) -> GlobalMandate {
        parse_global(&format!(
            r#"
[mandate]
schema = "g1"
version = 1
safes = [{safes}]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
        ))
        .unwrap()
    }
    // ───────────────────────────── coverage ─────────────────────────────

    #[test]
    fn a_fleet_fully_covered_is_global_and_an_uncovered_one_is_mixed() {
        let configured = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        assert_eq!(
            SchemaState::resolve(&configured, Some(&g1(r#""mainnet_safe", "base_safe""#))),
            SchemaState::Global
        );
        assert_eq!(
            SchemaState::resolve(&configured, None),
            SchemaState::PerChain
        );

        let mixed = SchemaState::resolve(&configured, Some(&g1(r#""mainnet_safe""#)));
        assert!(matches!(mixed, SchemaState::Mixed { .. }), "{mixed:?}");
    }

    /// `resolve` and `coverage_gap` compare EXACTLY. The registry renames a
    /// signed spelling to its configured key first
    /// (`registry::canonical_view_in`); a key the rename did not reach is not
    /// covered through a looser match.
    #[test]
    fn coverage_compares_configured_keys_exactly() {
        let lower = "0xabcdef0000000000000000000000000000000001".to_string();
        let doc = g1(r#""0xABCDEF0000000000000000000000000000000001""#);
        assert!(matches!(
            SchemaState::resolve(std::slice::from_ref(&lower), Some(&doc)),
            SchemaState::Mixed { .. }
        ));
        assert!(coverage_gap(std::slice::from_ref(&lower), &doc).is_some());
        assert!(names_safe(
            &doc,
            "0xABCDEF0000000000000000000000000000000001"
        ));
        assert!(!names_safe(&doc, &lower));
    }

    /// The refusal names the uncovered wallet and the one fix in plain words
    /// (sign limits that include it) and says exits still run.
    #[test]
    fn the_mixed_refusal_names_the_uncovered_wallet_and_the_fix() {
        let configured = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        let state = SchemaState::resolve(&configured, Some(&g1(r#""mainnet_safe""#)));
        let msg = state.mixed_refusal().expect("mixed must refuse");
        assert!(msg.contains("(base_safe)"), "{msg}");
        assert!(msg.contains("Nothing was sent"), "{msg}");
        assert!(
            msg.contains("Sign limits that include the new wallet"),
            "{msg}"
        );
        assert!(msg.contains("only withdrawals and exits can run"), "{msg}");
        // PerChain and Global never produce a refusal.
        assert_eq!(SchemaState::PerChain.mixed_refusal(), None);
        assert_eq!(SchemaState::Global.mixed_refusal(), None);
    }

    /// A document that covers only some configured safes is refused at
    /// activation, before anyone signs.
    #[test]
    fn a_partially_covering_document_is_refused_at_activation() {
        let configured = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        let gap = coverage_gap(&configured, &g1(r#""mainnet_safe""#)).expect("must refuse");
        assert!(gap.contains("base_safe"), "{gap}");
        assert!(
            gap.contains("the split this schema exists to prevent"),
            "{gap}"
        );
        assert_eq!(
            coverage_gap(&configured, &g1(r#""mainnet_safe", "base_safe""#)),
            None
        );
        // A document naming MORE safes than are configured is fine: a safe
        // can be removed from config without invalidating the signature.
        assert_eq!(
            coverage_gap(
                &configured,
                &g1(r#""mainnet_safe", "base_safe", "future_safe""#)
            ),
            None
        );
    }

    // ─────────────────────── cross-chain headroom ───────────────────────

    /// Spend on chain A consumes chain B's headroom — that is the entire point
    /// of a global budget.
    #[test]
    fn spend_on_one_chain_consumes_the_others_headroom() {
        let per_safe = vec![
            SafeSpend {
                safe: "mainnet_safe".into(),
                spent_24h_raw: U256::from(300_000_000u64), // 300.00 @ 6dp
                decimals: 6,
            },
            SafeSpend {
                safe: "base_safe".into(),
                spent_24h_raw: U256::from(120_000_000u64), // 120.00 @ 6dp
                decimals: 6,
            },
        ];
        let g = aggregate_spend(&per_safe, &BTreeMap::new(), Vec::new());
        assert_eq!(g.spent_24h, "420.00", "the global reading is the SUM");
        assert_eq!(g.per_safe.len(), 2);
        // Against a 500 budget, base_safe now has 80 of headroom, not 380.
        let budget = crate::portfolio::Signed::parse_humanized("500", 18).unwrap();
        let spent = crate::portfolio::Signed::parse_humanized(&g.spent_24h, 18).unwrap();
        assert_eq!((budget - spent).humanize(18), "80.00");
    }

    /// A dropped safe makes the aggregate INCOMPLETE and the flag says so (the
    /// pipeline fails increases closed on it). The sum still carries the
    /// scalable safes.
    #[test]
    fn a_dropped_safe_marks_the_aggregate_incomplete() {
        let per_safe = vec![SafeSpend {
            safe: "mainnet_safe".into(),
            spent_24h_raw: U256::from(300_000_000u64),
            decimals: 6,
        }];
        let g = aggregate_spend(&per_safe, &BTreeMap::new(), vec!["base_safe".into()]);
        assert!(g.is_incomplete(), "an unscalable safe = a partial reading");
        assert_eq!(g.unscalable, vec!["base_safe".to_string()]);
        // And with every safe scalable, the reading is complete.
        assert!(!aggregate_spend(&per_safe, &BTreeMap::new(), Vec::new()).is_incomplete());
    }

    /// Different accounting decimals must not corrupt the sum — lifted through
    /// the render, like every other cross-safe figure.
    #[test]
    fn safes_with_different_decimals_still_aggregate() {
        let per_safe = vec![
            SafeSpend {
                safe: "six".into(),
                spent_24h_raw: U256::from(10_000_000u64), // 10.00 @ 6dp
                decimals: 6,
            },
            SafeSpend {
                safe: "eighteen".into(),
                spent_24h_raw: U256::from(5u64) * U256::from(10u64).pow(U256::from(18u64)), // 5.00 @ 18dp
                decimals: 18,
            },
        ];
        assert_eq!(
            aggregate_spend(&per_safe, &BTreeMap::new(), Vec::new()).spent_24h,
            "15.00"
        );
    }

    /// An internal hop between our own safes does not consume the global
    /// budget, and the exclusion is disclosed by op id.
    #[test]
    fn an_internal_bridge_does_not_consume_the_global_budget() {
        let per_safe = vec![SafeSpend {
            safe: "mainnet_safe".into(),
            spent_24h_raw: U256::from(300_000_000u64),
            decimals: 6,
        }];
        let mut internal = BTreeMap::new();
        internal.insert(
            "mainnet_safe".to_string(),
            (U256::from(100_000_000u64), vec!["op-bridge-1".to_string()]),
        );
        let g = aggregate_spend(&per_safe, &internal, Vec::new());
        assert_eq!(
            g.spent_24h, "200.00",
            "the 100 internal hop is not deployment"
        );
        assert_eq!(g.excluded_internal, vec!["op-bridge-1".to_string()]);
        // The per-safe row is NOT rewritten — the ledger stays the source.
        assert_eq!(
            g.per_safe[0].1, "200.00",
            "the view nets it; the ledger keeps its rows"
        );
    }
}

// ─────────────────── gathering, degradation, provenance ───────────────────

/// What one safe contributed to the global reading, recorded on every
/// evaluation so a denial can be traced to the NAV it was measured against.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SafeProvenance {
    pub safe: String,
    pub chain: String,
    pub nav: String,
    pub currency: String,
    pub block: u64,
    pub data_age_seconds: i64,
    /// True when this safe's snapshot was older than its staleness bound and
    /// it was therefore EXCLUDED from the denominator.
    pub excluded_stale: bool,
}

/// The complete record attached to a G1 evaluation.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GlobalProvenance {
    pub basis: String,
    pub global_nav: String,
    pub conservative: String,
    pub safes: Vec<SafeProvenance>,
    /// Reporting only — G1 enforces, but the exposure numbers it binds on are
    /// still derived per read.
    pub recomputed: bool,
    /// The other governed Safes' HyperCore accounts were counted with reads no
    /// reference confirmed (the action is marked unconfirmed).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub other_safes_unconfirmed: bool,
    /// The largest value this action's position may have
    /// ([`crate::policy::global_eval::position_limit`]). For the refusal's own words.
    #[serde(skip)]
    pub position_limit: Option<U256>,
}

/// A snapshot older than this many multiples of the poll interval is stale
/// for the global denominator: the same bound as the portfolio layer
/// (`portfolio::stale_after_s`).
pub fn is_stale_for_global(data_age_seconds: i64, poll_interval_s: u64) -> bool {
    data_age_seconds > crate::portfolio::stale_after_s(poll_interval_s)
}

/// Build the denominator and its provenance from the per-safe docs the
/// roll-up already produced.
///
/// No second computation and no fresh RPC: a snapshot past its bound is what
/// `NavBasis::Degraded` is for (a tighter denominator, not a blocking re-read).
pub fn gather_denominator(
    docs: &[crate::portfolio::PortfolioDoc],
    global: &crate::portfolio::exposure::GlobalExposure,
    poll_interval_s: u64,
) -> (
    Option<crate::portfolio::Signed>,
    crate::policy::global_eval::NavBasis,
    GlobalProvenance,
) {
    use crate::policy::global_eval::NavBasis;
    use crate::portfolio::exposure::UNVERIFIABLE;
    let scale = crate::portfolio::exposure::GLOBAL_SCALE;

    let stale: Vec<&crate::portfolio::PortfolioDoc> = docs
        .iter()
        .filter(|d| is_stale_for_global(d.data_age_seconds, poll_interval_s))
        .collect();

    let safes: Vec<SafeProvenance> = docs
        .iter()
        .map(|d| SafeProvenance {
            safe: d.machine.clone(),
            chain: d.chain.clone(),
            nav: d.nav.amount.clone(),
            currency: d.nav.currency.clone(),
            block: d.block,
            data_age_seconds: d.data_age_seconds,
            excluded_stale: is_stale_for_global(d.data_age_seconds, poll_interval_s),
        })
        .collect();

    // Degraded: re-sum over the FRESH safes only. The excluded sibling's value
    // is dropped, which shrinks the denominator (the tighter reading).
    let (nav, basis) = if !stale.is_empty() {
        // The CONSERVATIVE sum over the fresh safes, never their plain sum: an
        // in-flight transfer between two fresh safes is subtracted as in the
        // full reading.
        let fresh: Vec<&crate::portfolio::PortfolioDoc> = docs
            .iter()
            .filter(|d| !is_stale_for_global(d.data_age_seconds, poll_interval_s))
            .collect();
        let inputs: Vec<crate::portfolio::exposure::SafeInput<'_>> = fresh
            .iter()
            .map(|d| crate::portfolio::exposure::SafeInput {
                safe: &d.machine,
                chain: &d.chain,
                chain_id: crate::chain::chain_id_for(&d.chain),
                nav: &d.nav.amount,
                currency: &d.nav.currency,
                decimals: d.nav.decimals,
                block: d.block,
                data_age_seconds: d.data_age_seconds,
                groups: &d.exposure_groups,
                in_flight: &d.bridges_in_flight,
            })
            .collect();
        let conservative = if inputs.is_empty() {
            None
        } else {
            let fresh_global = crate::portfolio::exposure::roll_up(&inputs, None);
            (fresh_global.nav.conservative != UNVERIFIABLE)
                .then(|| {
                    crate::portfolio::Signed::parse_humanized(&fresh_global.nav.conservative, scale)
                        .ok()
                })
                .flatten()
        };
        // The tighter reading holds only while the fresh subtotal stands for
        // something. With nothing fresh left, or a fresh subtotal at or below
        // zero, the total is UNKNOWN, never a known 0.00 (`nav_non_positive`
        // is for a complete total only).
        let unconfirmed =
            inputs.is_empty() || conservative.as_ref().is_some_and(|n| !n.is_positive());
        if unconfirmed {
            (
                None,
                NavBasis::Unconfirmed {
                    stale: stale
                        .iter()
                        .map(|d| crate::policy::global_eval::StaleSafe {
                            safe: d.machine.clone(),
                            chain: d.chain.clone(),
                            saved: saved_in_words(&d.as_of),
                            why: None,
                        })
                        .collect(),
                },
            )
        } else {
            (
                conservative,
                NavBasis::Degraded {
                    excluded: stale.iter().map(|d| d.machine.clone()).collect(),
                    stale_held: stale
                        .iter()
                        .flat_map(|d| {
                            d.exposure_groups.iter().map(|g| {
                                crate::policy::global_eval::StaleHeld {
                                    safe: crate::policy::global_eval::StaleSafe {
                                        safe: d.machine.clone(),
                                        chain: d.chain.clone(),
                                        saved: saved_in_words(&d.as_of),
                                        why: None,
                                    },
                                    protocol: g.protocol.clone(),
                                    chain: g.chain.clone(),
                                }
                            })
                        })
                        .collect(),
                },
            )
        }
    } else if global.nav.conservative != UNVERIFIABLE {
        // No looser fallback: an unverifiable conservative reading leaves the
        // denominator unknown, and the caps that divide by it deny increases
        // (`global_eval::nav_unknown`).
        (
            crate::portfolio::Signed::parse_humanized(&global.nav.conservative, scale).ok(),
            NavBasis::Conservative,
        )
    } else {
        (None, NavBasis::Conservative)
    };

    let prov = GlobalProvenance {
        basis: basis.rule_token(),
        global_nav: global.nav.amount.clone(),
        conservative: global.nav.conservative.clone(),
        safes,
        recomputed: true,
        other_safes_unconfirmed: false,
        position_limit: None,
    };
    (nav, basis, prov)
}

/// A snapshot's RFC 3339 `as_of` as the words every saved-reading sentence
/// uses; the raw stamp if it does not parse.
fn saved_in_words(as_of: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(as_of)
        .map(|d| {
            d.with_timezone(&chrono::Utc)
                .format("%-d %b %Y, %H:%M UTC")
                .to_string()
        })
        .unwrap_or_else(|_| as_of.to_string())
}

#[cfg(test)]
mod gather_tests {
    use super::*;
    use crate::policy::global_eval::NavBasis;
    use crate::portfolio::exposure::{GlobalExposure, UNVERIFIABLE};

    fn doc(machine: &str, chain: &str, nav: &str, age: i64) -> crate::portfolio::PortfolioDoc {
        crate::portfolio::PortfolioDoc {
            machine: machine.into(),
            chain: chain.into(),
            as_of: "2026-08-03T00:00:00Z".into(),
            block: 100,
            data_age_seconds: age,
            nav: crate::portfolio::Nav {
                amount: nav.into(),
                currency: "USDC".into(),
                decimals: Some(6),
            },
            idle_balances: vec![],
            positions: vec![],
            guardrails: crate::portfolio::Guardrails {
                operating_mode: "OPEN".into(),
                paused: false,
                suspended: false,
                max_swap_loss_bps: 0,
                max_pos_increase_loss_bps: 0,
                max_pos_decrease_loss_bps: 0,
                instr_cooldown_s: None,
                root: String::new(),
                root_matches_local_rootfile: crate::portfolio::RootMatch::Known(true),
            },
            policy: None,
            bridges_in_flight: vec![],
            exposure_groups: vec![],
            history: None,
            warnings: vec![],
        }
    }

    fn roll_up(docs: &[crate::portfolio::PortfolioDoc]) -> GlobalExposure {
        let inputs: Vec<crate::portfolio::exposure::SafeInput<'_>> = docs
            .iter()
            .map(|d| crate::portfolio::exposure::SafeInput {
                safe: &d.machine,
                chain: &d.chain,
                chain_id: crate::chain::chain_id_for(&d.chain),
                nav: &d.nav.amount,
                currency: &d.nav.currency,
                decimals: d.nav.decimals,
                block: d.block,
                data_age_seconds: d.data_age_seconds,
                groups: &d.exposure_groups,
                in_flight: &d.bridges_in_flight,
            })
            .collect();
        crate::portfolio::exposure::roll_up(&inputs, None)
    }

    /// The happy path: both fresh ⇒ the CONSERVATIVE reading binds, and every
    /// safe's NAV/block/age is on the record.
    #[test]
    fn fresh_safes_use_the_conservative_reading_with_full_provenance() {
        let docs = vec![
            doc("mainnet_safe", "mainnet", "10.00", 5),
            doc("base_safe", "base", "5.00", 5),
        ];
        let g = roll_up(&docs);
        let (nav, basis, prov) = gather_denominator(&docs, &g, 60);
        assert_eq!(basis, NavBasis::Conservative);
        assert_eq!(nav.unwrap().humanize(18), "15.00");
        assert_eq!(prov.basis, "global.nav.conservative");
        assert_eq!(prov.safes.len(), 2);
        let m = prov
            .safes
            .iter()
            .find(|s| s.safe == "mainnet_safe")
            .unwrap();
        assert_eq!(
            (m.nav.as_str(), m.block, m.data_age_seconds),
            ("10.00", 100, 5)
        );
        assert!(!m.excluded_stale);
        assert!(
            prov.recomputed,
            "exposure is derived per read, never a stored copy"
        );
    }

    /// A sibling past its staleness bound is EXCLUDED, which shrinks the
    /// denominator, and the record says which and why.
    #[test]
    fn a_stale_sibling_is_excluded_and_the_denominator_shrinks() {
        // stale_after_s(60) = 180.
        let docs = vec![
            doc("mainnet_safe", "mainnet", "10.00", 5),
            doc("base_safe", "base", "5.00", 999),
        ];
        let g = roll_up(&docs);
        let (nav, basis, prov) = gather_denominator(&docs, &g, 60);
        assert_eq!(
            nav.unwrap().humanize(18),
            "10.00",
            "the stale sibling's 5.00 must NOT inflate the denominator"
        );
        assert_eq!(
            basis,
            NavBasis::Degraded {
                excluded: vec!["base_safe".into()],
                stale_held: vec![],
            }
        );
        assert_eq!(prov.basis, "global.nav.degraded_excluding:base_safe");
        let b = prov.safes.iter().find(|s| s.safe == "base_safe").unwrap();
        assert!(
            b.excluded_stale,
            "the record must say WHICH safe was dropped"
        );
        // The bound is the existing one.
        assert!(!is_stale_for_global(180, 60));
        assert!(is_stale_for_global(181, 60));
    }

    /// The degraded denominator is the CONSERVATIVE sum over the fresh Safes,
    /// never their plain sum: an in-flight transfer between two fresh Safes is
    /// not counted twice when a third is stale.
    #[test]
    fn a_degraded_denominator_still_subtracts_the_double_count() {
        let mut docs = vec![
            doc("mainnet_safe", "mainnet", "10.00", 5),
            doc("base_safe", "base", "5.00", 5),
            doc("arb_safe", "arbitrum", "7.00", 999),
        ];
        docs[0]
            .bridges_in_flight
            .push(crate::portfolio::InFlightBridge {
                valuation_complete: Some(true),
                op_id: "op-1".into(),
                bridge: "cctp_v2".into(),
                dest_chain: "base".into(),
                dest_chain_id: 8453,
                token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
                amount_raw: "3000000".into(),
                state: "sent".into(),
                sent_unix: 1,
                tracking_gap: None,
                arrived: false,
                counted_there: None,
                value_raw: Some(crate::portfolio::Signed::credit(
                    alloy::primitives::U256::from(3_000_000u64),
                )),
            });
        let g = roll_up(&docs);
        let (nav, basis, _) = gather_denominator(&docs, &g, 60);
        assert!(matches!(basis, NavBasis::Degraded { .. }));
        assert_eq!(
            nav.unwrap().humanize(18),
            "12.00",
            "15 fresh minus the 3 at risk"
        );

        // An at-risk op between fresh Safes that cannot be valued: unknown.
        docs[0].bridges_in_flight[0].value_raw = None;
        docs[0].bridges_in_flight[0].valuation_complete = None;
        let g = roll_up(&docs);
        let (nav, _, _) = gather_denominator(&docs, &g, 60);
        assert!(nav.is_none(), "never the plain sum");
    }

    /// A transfer between two governed Safes valued at zero although it
    /// carries an amount may be in both Safes' totals; nothing can be
    /// subtracted for it, so the conservative total is unknown.
    #[test]
    fn a_zero_valued_transfer_with_an_amount_makes_the_total_unknown() {
        let mut docs = vec![
            doc("mainnet_safe", "mainnet", "10.00", 5),
            doc("base_safe", "base", "5.00", 5),
        ];
        docs[0]
            .bridges_in_flight
            .push(crate::portfolio::InFlightBridge {
                valuation_complete: Some(true),
                op_id: "op-late".into(),
                bridge: "across_v4".into(),
                dest_chain: "base".into(),
                dest_chain_id: 8453,
                token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
                amount_raw: "3000000".into(),
                state: "sent".into(),
                sent_unix: 1,
                tracking_gap: None,
                arrived: false,
                counted_there: None,
                value_raw: Some(crate::portfolio::Signed::ZERO),
            });
        let g = roll_up(&docs);
        assert_eq!(g.nav.conservative, UNVERIFIABLE);
        let (nav, _, _) = gather_denominator(&docs, &g, 60);
        assert!(nav.is_none());
        // A zero AMOUNT is a real zero.
        docs[0].bridges_in_flight[0].amount_raw = "0".into();
        let g = roll_up(&docs);
        assert_eq!(g.nav.conservative, "15.00");
    }

    /// An unverifiable conservative NAV is NOT replaced by the looser plain
    /// sum; the denominator is unknown, so caps deny increases.
    #[test]
    fn an_unverifiable_conservative_leaves_the_denominator_unknown() {
        let mut docs = vec![
            doc("mainnet_safe", "mainnet", "10.00", 5),
            doc("base_safe", "base", "5.00", 5),
        ];
        docs[0]
            .bridges_in_flight
            .push(crate::portfolio::InFlightBridge {
                valuation_complete: None,
                op_id: "op-1".into(),
                bridge: "across-v4".into(),
                dest_chain: "base".into(),
                dest_chain_id: 8453,
                token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".into(),
                amount_raw: "1".into(),
                state: "sent".into(),
                sent_unix: 1,
                tracking_gap: None,
                arrived: false,
                counted_there: None,
                value_raw: None,
            });
        let g = roll_up(&docs);
        assert_eq!(g.nav.conservative, UNVERIFIABLE);
        let (nav, basis, prov) = gather_denominator(&docs, &g, 60);
        assert!(nav.is_none(), "no looser fallback");
        assert_eq!(basis, NavBasis::Conservative);
        assert_eq!(prov.conservative, UNVERIFIABLE);
    }

    /// Staleness takes precedence over the conservative/plain question: a
    /// stale sibling is excluded regardless (the tighter reading).
    #[test]
    fn staleness_wins_over_the_conservative_reading() {
        let docs = vec![
            doc("mainnet_safe", "mainnet", "10.00", 5),
            doc("base_safe", "base", "5.00", 9_999),
        ];
        let g = roll_up(&docs);
        let (nav, basis, _) = gather_denominator(&docs, &g, 60);
        assert!(matches!(basis, NavBasis::Degraded { .. }));
        assert_eq!(nav.unwrap().humanize(18), "10.00");
    }

    fn stale_names(basis: &NavBasis) -> Vec<String> {
        match basis {
            NavBasis::Unconfirmed { stale } => stale.iter().map(|s| s.safe.clone()).collect(),
            other => panic!("expected an unknown total, got {other:?}"),
        }
    }

    /// Every Safe stale: nothing is left to sum, so the total is UNKNOWN
    /// (named), never 0.
    #[test]
    fn an_all_stale_denominator_is_unknown_never_zero() {
        let docs = vec![
            doc("base_safe", "base", "29.99", 87_960),
            doc("hyperevm_safe", "hyperevm", "0.00", 2_520),
        ];
        let g = roll_up(&docs);
        let (nav, basis, prov) = gather_denominator(&docs, &g, 60);
        assert!(nav.is_none(), "unknown, not 0: {nav:?}");
        assert_eq!(stale_names(&basis), vec!["base_safe", "hyperevm_safe"]);
        assert_eq!(
            prov.basis,
            "global.nav.unknown_stale:base_safe,hyperevm_safe"
        );
    }

    /// The Safe holding the value is stale and the only fresh one holds 0.00:
    /// dropping it cannot make a known 0.00.
    #[test]
    fn a_stale_safe_with_value_and_a_fresh_zero_is_unknown() {
        let docs = vec![
            doc("base_safe", "base", "29.99", 87_960),
            doc("hyperevm_safe", "hyperevm", "0.00", 155),
        ];
        let g = roll_up(&docs);
        let (nav, basis, _) = gather_denominator(&docs, &g, 60);
        assert!(nav.is_none(), "unknown, not 0.00: {nav:?}");
        assert_eq!(stale_names(&basis), vec!["base_safe"]);
        let NavBasis::Unconfirmed { stale } = basis else {
            unreachable!()
        };
        assert_eq!(stale[0].chain, "base");
        assert_eq!(
            stale[0].saved, "3 Aug 2026, 00:00 UTC",
            "the saved time in words"
        );
    }

    /// A COMPLETE total of 0 is still a measured 0, so `nav_non_positive`
    /// keeps firing for it.
    #[test]
    fn a_complete_total_of_zero_is_still_a_known_zero() {
        let docs = vec![
            doc("base_safe", "base", "0.00", 5),
            doc("hyperevm_safe", "hyperevm", "0.00", 5),
        ];
        let g = roll_up(&docs);
        let (nav, basis, _) = gather_denominator(&docs, &g, 60);
        assert_eq!(basis, NavBasis::Conservative);
        let nav = nav.expect("a complete total is known");
        assert!(!nav.is_positive());
        assert_eq!(nav.humanize(18), "0.00");
    }
}

// ───────────────────────────── projection ─────────────────────────────

/// Project a G1 document + one chain's overlay into the per-chain-shaped
/// `Mandate` the existing engine evaluates for per-action caps.
///
/// One engine, one evaluation path. Both inputs are destructured
/// exhaustively, so adding a field to `GlobalBody`, `GlobalCaps` or
/// `ChainOverlay` stops compiling until it is placed (or bound to `_` as
/// global-only). Global-only caps (concentration, protocol, leverage, chain
/// allocation) are NOT projected: `global_eval` evaluates them against global NAV.
pub fn project_for_action(
    g: &GlobalMandate,
    chain: &str,
    machine: &str,
) -> crate::policy::mandate::Mandate {
    let crate::policy::global::GlobalBody {
        circuit_breaker_enabled,
        caps,
        cadence: global_cadence,
        review,
        scope,
        staleness,
        circuit_breaker,
        // Renewal consent is not per-action policy.
        auto_renew: _,
    } = &g.global;
    let crate::policy::global::GlobalCaps {
        per_tx,
        per_token,
        per_target,
        per_target_daily,
        daily_deployment,
        // Global-only: evaluated by global_eval against global NAV, so bound
        // to `_` here.
        max_position_concentration_pct: _,
        max_protocol_concentration_pct: _,
        max_group_leverage: _,
        max_perp_leverage: _,
        exit_capacity_pct,
    } = caps;

    let resolved_overlay = super::overlay_scope::resolve(g, chain);
    let overlay_scope_error = resolved_overlay.as_ref().err().cloned();
    let overlay = resolved_overlay.ok().flatten();
    let (o_hour, o_day, o_allow_debt, o_denied_ids) = match overlay {
        Some(crate::policy::global::ChainOverlay {
            // Global-only overlay fields, same reasoning as above.
            max_nav_allocation_pct: _,
            max_position_concentration_pct: _,
            max_protocol_concentration_pct: _,
            max_actions_per_hour,
            max_actions_per_day,
            allow_debt_positions,
            denied_position_ids,
        }) => (
            *max_actions_per_hour,
            *max_actions_per_day,
            *allow_debt_positions,
            denied_position_ids.clone(),
        ),
        None => (None, None, None, None),
    };

    // Cadence: the global counts are the ceiling and an overlay may only
    // tighten from there, so `min` is the whole rule. An absent overlay
    // inherits the fleet-wide cap.
    let cadence = crate::policy::mandate::Cadence {
        max_actions_per_hour: global_cadence
            .max_actions_per_hour
            .min(o_hour.unwrap_or(u32::MAX)),
        max_actions_per_day: global_cadence
            .max_actions_per_day
            .min(o_day.unwrap_or(u32::MAX)),
    };

    // An overlay may only tighten (validated at activation): permission
    // survives only where both the global scope and the overlay grant it.
    let mut merged_scope = scope.clone();
    if let Some(a) = o_allow_debt {
        merged_scope.allow_debt_positions = scope.allow_debt_positions && a;
    }
    if let Some(ids) = o_denied_ids {
        for id in ids {
            if !merged_scope.denied_position_ids.contains(&id) {
                merged_scope.denied_position_ids.push(id);
            }
        }
    }

    crate::policy::mandate::Mandate {
        mandate: crate::policy::mandate::MandateHeader {
            version: g.mandate.version,
            machine: machine.to_string(),
            activated_at: g.mandate.activated_at.clone(),
            caps_unvalidated: g.mandate.caps_unvalidated.clone(),
        },
        caps: crate::policy::mandate::Caps {
            per_tx: per_tx.clone(),
            per_token: per_token.clone(),
            per_target: per_target.clone(),
            per_target_daily: per_target_daily.clone(),
            daily_deployment: daily_deployment.clone(),
            // NOT projected — see the doc comment.
            max_position_concentration_pct: None,
            exit_capacity_pct: *exit_capacity_pct,
        },
        cadence,
        staleness: staleness.clone(),
        review: review.clone(),
        confirm: None,
        scope: merged_scope,
        circuit_breaker: circuit_breaker.clone(),
        g1_circuit_breaker_disabled: *circuit_breaker_enabled == Some(false),
        g1_overlay_scope_error: overlay_scope_error,
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::policy::global::parse_global;

    fn doc(extra: &str) -> GlobalMandate {
        parse_global(&format!(
            r#"
[mandate]
schema = "g1"
version = 7
safes = ["mainnet_safe", "base_safe"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20
max_group_leverage = "3"
{extra}

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
        ))
        .unwrap()
    }

    /// A G1 `per_tx` with more fractional digits than a governed safe's
    /// accounting currency carries parses at the nominal 18-decimal basis but
    /// is unenforceable on that safe (`mandate.unparseable_cap` denies every
    /// action, exits included). Activation runs `validate_mandate_for_safe` on
    /// the projection for each governed safe.
    #[test]
    fn a_7dp_global_cap_is_unenforceable_on_a_6dp_safe() {
        // per_tx with 7 decimal places (a standalone doc — `doc` fixes per_tx).
        let over_precise = parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"base_safe\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"1000.1234567\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n",
        )
        .expect("parses — 7dp is fine at the 18dp global basis");

        // It passes validate_global (the nominal 18-decimal check).
        crate::policy::global::validate_global(&over_precise)
            .expect("valid at the global basis, which is the whole problem");

        let projection = project_for_action(&over_precise, "base", "base_safe");
        // On a 6-decimal safe: refused at activation.
        assert!(
            crate::policy::mandate::validate_mandate_for_safe(&projection, 6).is_err(),
            "a 7-decimal cap must be refused at a 6-decimal safe — otherwise it denies every \
             action at runtime, exits included"
        );
        // On an 18-decimal safe: representable, so it activates there.
        crate::policy::mandate::validate_mandate_for_safe(&projection, 18)
            .expect("18 decimals can represent 7 fractional digits");
    }

    /// Per-action caps come across; global-only caps deliberately do NOT —
    /// projecting concentration would re-evaluate it against ONE safe's NAV,
    /// which is the defect G1 exists to remove.
    #[test]
    fn per_action_caps_project_and_global_only_caps_do_not() {
        let m = project_for_action(&doc(""), "mainnet", "mainnet_safe");
        assert_eq!(m.caps.per_tx, "100");
        assert_eq!(m.caps.daily_deployment, "500");
        assert_eq!(m.mandate.version, 7);
        assert_eq!(m.mandate.machine, "mainnet_safe");
        assert_eq!(
            m.caps.max_position_concentration_pct, None,
            "concentration is evaluated GLOBALLY; projecting it would divide by one safe's NAV"
        );
    }

    /// The overlay is visible in the projection.
    #[test]
    fn a_chain_overlay_reaches_the_projected_mandate() {
        let g = doc(
            "\n[chains.mainnet]\nmax_actions_per_hour = 2\nmax_actions_per_day = 5\nallow_debt_positions = false\ndenied_position_ids = [\"p9\"]\n",
        );
        let m = project_for_action(&g, "mainnet", "mainnet_safe");
        assert_eq!(m.cadence.max_actions_per_hour, 2);
        assert_eq!(m.cadence.max_actions_per_day, 5);
        assert!(
            !m.scope.allow_debt_positions,
            "the overlay denies debt on this chain"
        );
        assert!(m.scope.denied_position_ids.contains(&"p9".to_string()));

        // A chain with no overlay inherits the global cadence.
        let other = project_for_action(&g, "base", "base_safe");
        assert_eq!(
            other.cadence.max_actions_per_hour, 4,
            "an absent overlay must INHERIT the fleet cap, never remove it"
        );
        assert_eq!(other.cadence.max_actions_per_day, 20);
        assert!(!other.scope.denied_position_ids.contains(&"p9".to_string()));
        assert_eq!(other.caps.per_tx, "100", "the global body still applies");
    }

    /// An overlay may only tighten, so merging must never be able to relax the
    /// global scope even if validation were bypassed.
    #[test]
    fn scope_merging_can_only_tighten() {
        let g = doc(
            "\n[global.scope]\nallow_debt_positions = false\ndenied_position_ids = [\"a\"]\n\n[chains.mainnet]\ndenied_position_ids = [\"b\"]\n",
        );
        let m = project_for_action(&g, "mainnet", "mainnet_safe");
        assert!(
            !m.scope.allow_debt_positions,
            "a global denial survives an overlay that is silent"
        );
        // Union, not replacement: the global denial survives the overlay.
        assert!(m.scope.denied_position_ids.contains(&"a".to_string()));
        assert!(m.scope.denied_position_ids.contains(&"b".to_string()));
    }

    /// The projected document satisfies the ordinary per-chain validator.
    #[test]
    fn the_projection_is_a_valid_per_chain_mandate() {
        let m = project_for_action(&doc(""), "mainnet", "mainnet_safe");
        crate::policy::mandate::validate_mandate(&m, "OPEN")
            .expect("a projected mandate must be structurally valid");
    }
}

#[cfg(test)]
mod end_to_end_tests {
    use super::*;
    use crate::policy::global::parse_global;

    const G1_DOC: &str = r#"
[mandate]
schema = "g1"
version = 1
safes = ["mainnet_safe", "base_safe"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"

[chains.mainnet]
max_actions_per_hour = 2
"#;
    /// Removing the G1 document rolls the whole fleet back in one step.
    #[test]
    fn removing_the_document_rolls_the_whole_fleet_back() {
        let configured = vec!["mainnet_safe".to_string(), "base_safe".to_string()];
        let g1 = parse_global(G1_DOC).unwrap();
        assert_eq!(
            SchemaState::resolve(&configured, Some(&g1)),
            SchemaState::Global
        );
        assert_eq!(
            SchemaState::resolve(&configured, None),
            SchemaState::PerChain
        );
    }
}

#[cfg(test)]
mod per_chain_untouched_tests {
    /// The per-chain arm of mandate selection is the original
    /// `active(machine, mode)` lookup, and `g1` is `None` unless a G1 document
    /// exists on disk and covers every configured safe. Pins the source shape
    /// of `pipeline::governing_mandate`; `policy_for` goes through it.
    #[test]
    fn the_per_chain_arm_is_the_original_lookup() {
        const SRC: &str = include_str!("../pipeline/mod.rs");
        let start = SRC
            .find("mandates.active_per_chain(machine, operating_mode).map(|m| {")
            .expect("the per-chain arm must exist in `governing_mandate`");
        let arm = &SRC[start..start + 600];
        assert!(
            arm.contains("schema: \"per_chain\"") && arm.contains("version: m.mandate.version"),
            "the per-chain arm must remain the original active() lookup, unchanged:\n{arm}"
        );
        // The evaluation path reaches it through that one resolution.
        assert!(
            SRC.contains("None => governing_mandate(ctx, machine, &sim.operating_mode)")
                && SRC.contains("Error::MandateRequired(machine.to_string())"),
            "policy_for must select the mandate through `governing_mandate`"
        );
        // G1 is only reachable when the fleet is fully on G1, or for a mixed
        // fleet's exit, which is refused right after classification unless the
        // engine calls it one.
        assert!(
            SRC.contains("matches!(schema, crate::policy::g1_runtime::SchemaState::Global)"),
            "the projection arm must be gated on SchemaState::Global"
        );
        assert!(
            SRC.contains("let mixed_refusal = schema.mixed_refusal();")
                && SRC.contains("&& !mixed_fleet_permits(result.classification)"),
            "a mixed fleet must refuse everything the engine does not classify as an exit"
        );
    }
}

#[cfg(test)]
mod wiring_tests {
    /// The owner flow is reachable. Source-level: a scan catches tools that
    /// exist but that nothing calls, which a unit test of the library path
    /// does not.
    #[test]
    fn the_owner_flow_is_actually_wired() {
        const TOOLS: &str = include_str!("../tools/write_tools.rs");
        const OWNER: &str = include_str!("../owner/mod.rs");

        // 1. Propose is a real tool, two-stage, and stores under the reserved key.
        assert!(TOOLS.contains("pub(crate) async fn propose_global_mandate("));
        assert!(
            TOOLS.contains("interview::interview_scoped("),
            "the propose tool must run the built interview, not re-derive one"
        );
        assert!(
            TOOLS.contains("interview::global_from_scoped_answers"),
            "and must build the document through the guarded builder"
        );
        assert!(
            TOOLS.contains("g1::GLOBAL_PROPOSAL_KEY"),
            "the proposal must be stored under the reserved key the owner endpoint branches on"
        );
        assert!(
            TOOLS.contains("global_limits_message"),
            "the propose tool must return the message the owner signs"
        );

        // 2. The owner endpoint branches on that key and verifies the GLOBAL domain.
        assert!(OWNER.contains("crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY"));
        assert!(
            OWNER.contains("message_for_proposal_in(&proposal"),
            "activation must verify the SERVED message — the string /api/pending handed the page"
        );
        assert!(
            OWNER.contains("ctx.mandates.activate_global"),
            "and must activate through the registry's coverage/version-checked path"
        );

        // 3. Rollback is NOT an MCP tool: it removes every global cap, a
        //    loosening the agent must never perform on itself. The note
        //    explaining why stays.
        assert!(
            !TOOLS.contains("async fn deactivate_global_mandate("),
            "rollback must not be an MCP tool — it is a self-approval surface"
        );
        assert!(
            TOOLS.contains("ROLLBACK IS NOT AN MCP TOOL"),
            "the reasoning must survive, or someone re-adds it"
        );

        // 4. The per-chain activation path is untouched.
        assert!(
            OWNER.contains("activation::verify_signature_over("),
            "…through the one verifier, which takes a message rather than building one"
        );

        // 5. No MCP surface may AUTHORIZE. Activation requires a Safe owner's
        //    signature over the exact presented bytes; the submit tool only
        //    transports a signature produced on the user's own device. The
        //    operator key alone never produces an activation, and the batch
        //    relay counts only collected owner signatures.
        //    `a_bad_paste_dies_before_activation` (write_tools tests) drives
        //    malformed and changed pastes through the submit tool and asserts
        //    nothing activates; it covers tools that ignore the signature.
        assert!(
            TOOLS.contains("async fn submit_mandate_signature("),
            "the headless wire exists — if it was removed, the spec's paste-back loop is gone \
             and this invariant's amendment should be re-argued, not silently reverted"
        );
        assert!(
            TOOLS.contains("activate_g1_with_signature"),
            "the tool must activate through THE ONE factored flow the owner page runs"
        );
        assert!(
            !TOOLS.contains("mandates.activate_global"),
            "no tool touches the registry's activation directly — the factored flow in owner/ \
             (behind signature verification) is the only route"
        );
        assert!(
            TOOLS.contains("a_bad_paste_dies_before_activation"),
            "the signature-washing watcher must exist by this exact name — see the coverage \
             note above"
        );
        // The consent half: `the_show_step_explains_the_mandate_it_asks_to_sign`
        // fails when a signing surface produces zero readable rows, which the
        // other renderer guards do not catch.
        assert!(
            TOOLS.contains("readable_terms_or_refusal("),
            "the headless SHOW step must route its terms through the ONE producer's gate — a \
             second renderer is exactly the repair that is ruled out"
        );
        assert!(
            TOOLS.contains("the_show_step_explains_the_mandate_it_asks_to_sign"),
            "the covering instrument for a ZERO-ROWS signing surface must exist by this exact \
             name — the authorization is the owner's signature over bytes they can READ, and \
             no other guard in this crate fails when the reading is absent"
        );
    }

    /// The G1 activation branch validates caps against each governed safe's
    /// accounting decimals before it activates, as the per-chain path does.
    /// Source-level because the endpoint needs a live signature and chain read.
    #[test]
    fn g1_activation_validates_caps_at_each_safes_decimals() {
        const OWNER: &str = include_str!("../owner/mod.rs");
        let prod = OWNER.split("\n#[cfg(test)]").next().unwrap_or(OWNER);
        // The check runs, and it runs BEFORE the write.
        let check_at = prod
            .find("caps_representable_at_safe_decimals(&ctx, safe, &projection)")
            .expect("the G1 branch must validate caps at each governed safe's decimals");
        let activate_at = prod
            .find("ctx.mandates.activate_global(&doc)")
            .expect("the G1 branch activates");
        assert!(
            check_at < activate_at,
            "the per-safe decimals check must run BEFORE activate_global — otherwise an \
             unenforceable cap reaches disk and denies every action, exits included"
        );
        // And it iterates the GOVERNED safes, not just one.
        assert!(
            prod.contains("for safe in &doc.mandate.safes"),
            "the check must cover every governed safe, since any of them may execute the caps"
        );
    }

    /// Rollback exists on the owner endpoint, behind a signature, with its own
    /// signing domain.
    #[test]
    fn rollback_is_an_owner_route_and_only_an_owner_route() {
        const TOOLS: &str = include_str!("../tools/write_tools.rs");
        const OWNER: &str = include_str!("../owner/mod.rs");
        const REGISTRY: &str = include_str!("registry.rs");

        // The route is wired, verifies its OWN domain, and goes through the
        // registry's atomic removal.
        assert!(
            OWNER.contains("/api/global-mandate/deactivate"),
            "the rollback route must be reachable"
        );
        assert!(
            OWNER.contains("activation::global_deactivation_message("),
            "rollback must build the DEACTIVATION domain — using the activation domain would let \
             a signature that added caps be replayed to remove them"
        );
        assert!(
            OWNER.contains("ctx.mandates.deactivate_global()"),
            "and must go through the registry's one-removal path"
        );

        // The agent cannot reach it: `write_tools` is the whole agent-facing
        // write surface, so a call to a deactivation entry point there is a
        // path to a loosening. Comments are stripped first because the file
        // keeps a note naming the removed tool.
        let code: String = TOOLS
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for forbidden in [
            "deactivate_global",
            "global_deactivation_message",
            "/api/global-mandate",
        ] {
            assert!(
                !code.contains(forbidden),
                "`{forbidden}` must not be reachable from the agent-facing tool surface — rollback \
                 removes every global cap, and an agent must never perform a loosening on itself"
            );
        }
        // The note naming the removed tool must survive (checked against the
        // raw file).
        assert!(
            TOOLS.contains("deactivate_global_mandate"),
            "the in-source note naming the tool that was removed must stay, or the next person \
             re-adds it"
        );

        // The registry's removal is only called from the owner endpoint.
        assert!(
            REGISTRY.contains("pub fn deactivate_global(&self)"),
            "the atomic removal lives in the registry"
        );
    }

    /// One population path, and its mode is a property of state: whether the
    /// interview carries baselines depends on whether a document is governing,
    /// not on anything a caller passes.
    #[test]
    fn the_interview_is_one_path_whose_mode_is_state() {
        const TOOLS: &str = include_str!("../tools/write_tools.rs");

        assert!(
            TOOLS.contains("let active = ctx.mandates.active_global();"),
            "the mode must be read from STATE"
        );
        assert!(
            TOOLS.contains("(None, Some(m)) => interview::Baseline::Revision(m)")
                && TOOLS.contains("(None, None) => interview::Baseline::Adoption"),
            "…and map directly onto the two modes, with no third option and no flag"
        );
        // `based_on_proposal` (this owner's single pending proposal) only
        // chooses which document is the Revision baseline; it can never reach
        // Adoption.
        assert!(
            TOOLS.contains("(Some((_, (_, doc))), _) => interview::Baseline::Revision(doc)")
                && TOOLS.matches("interview::Baseline::Adoption").count() == 1,
            "a named proposal yields a Revision baseline only, never the blank form"
        );
        // The removed translation path stays removed.
        for gone in [
            "render_translation",
            "blank_slate_draft",
            "per_safe.is_empty()",
        ] {
            assert!(
                !TOOLS.contains(gone),
                "`{gone}` is part of the removed translation path — it must not come back"
            );
        }
        // One builder, still.
        assert_eq!(
            TOOLS
                .matches("interview::global_from_scoped_answers")
                .count(),
            1,
            "exactly one document builder — a second would be a second place for a value to \
             be defaulted"
        );
    }

    /// One version floor, computed in one function: numbering and the
    /// activation check ask the same function so they cannot drift apart.
    #[test]
    fn the_version_floor_is_computed_in_exactly_one_place() {
        const REGISTRY: &str = include_str!("registry.rs");
        const TOOLS: &str = include_str!("../tools/write_tools.rs");
        const SERVER: &str = include_str!("../tools/mod.rs");

        // The production half of the registry (its own tests build floors
        // deliberately).
        let registry_src = REGISTRY
            .split("\n#[cfg(test)]")
            .next()
            .expect("the production prefix");

        // ONE reader of the durable record, and ONE reader of the document.
        assert_eq!(
            registry_src.matches("self.global_floor_path").count(),
            2,
            "the recorded floor is read in `global_version_floor` and written in \
             `note_global_version` — a third site is a second implementation"
        );
        assert_eq!(
            registry_src.matches("pub fn global_version_floor").count(),
            1,
            "one definition of the floor"
        );

        // The proposal floor is the global floor plus the per-chain half —
        // it must DELEGATE, not re-derive.
        let proposal = registry_src
            .split("pub fn global_proposal_floor")
            .nth(1)
            .and_then(|s| s.split("\n    pub fn ").next())
            .expect("global_proposal_floor is defined");
        assert!(
            proposal.contains("self.global_version_floor()") && !proposal.contains("parse_global"),
            "global_proposal_floor must ask for the floor, not build one"
        );

        // The activation check consults the shared floor rather than building
        // its own from the loaded document.
        let activate = registry_src
            .split("pub fn activate_global")
            .nth(1)
            .and_then(|s| s.split("pub fn deactivate_global").next())
            .expect("activate_global is defined above deactivate_global");
        assert!(
            activate.contains("let floor = self.global_version_floor();"),
            "activate_global must compare against THE floor"
        );
        assert!(
            !activate.contains("parse_global"),
            "activate_global parses a version of its own — that is the second encoding this \
             defect was made of"
        );

        // The numbering side delegates entirely.
        assert!(
            TOOLS.contains("let floor = ctx.mandates.global_proposal_floor(&safes);"),
            "propose_global_mandate must ask the registry for the floor"
        );
        for gone in [
            "current_global_version",
            "filter_map(|s| ctx.mandates.current_version(s))",
        ] {
            assert!(
                !TOOLS.contains(gone),
                "`{gone}` is numbering computing its own floor — the exact split that let a \
                 re-proposal re-issue a version that had already governed real funds"
            );
        }

        // The recovery path is wired: the floor is reconciled at startup.
        assert!(
            SERVER.contains("mandates.reconcile_global_floor(&bodies)"),
            "the floor must be reconciled from the activated-proposal history at startup"
        );
        // Both reconciliations (boot and refresh_state) take the floor's own
        // history, which leaves out an intent never written.
        assert_eq!(
            SERVER
                .matches("crate::owner::proposal_records::floor_bodies(")
                .count(),
            2,
            "boot and refresh_state reconcile the floor from proposal_records::floor_bodies"
        );
        assert!(
            !SERVER.contains("activated_proposal_bodies("),
            "the floor is never reconciled from activated_proposal_bodies (it counts intents \
             that were never written)"
        );
    }

    /// The two domains must stay distinct at the call sites, not just in the
    /// functions: a per-chain signature over G1 bytes must land on the global
    /// verifier and fail, never on the per-chain one and pass.
    #[test]
    fn the_global_branch_returns_before_the_per_chain_lookup() {
        const OWNER: &str = include_str!("../owner/mod.rs");
        let g1_at = OWNER
            .find("crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY")
            .expect("the G1 branch exists");
        let per_chain_at = OWNER
            .find("let chain = match ctx.settings.machines.get(&proposal.machine)")
            .expect("the per-chain lookup exists");
        assert!(
            g1_at < per_chain_at,
            "the G1 branch must return BEFORE the per-chain machine lookup — otherwise a global \
             proposal falls through to a lookup its reserved key can never satisfy"
        );
    }
}
