//! A removed package keeps governing the leaves still in the live root.
//!
//! Removing a package is local, but the signed root keeps its leaves
//! executable. So the package's direction and egress claims, and the last
//! curator status it gave its positions, stay in force until the root no longer
//! holds those leaves. Every path that cannot prove a restriction is lifted
//! keeps it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::provenance::{MachineProvenance, PackageRef};
use super::registry::{InstalledPackage, PackageRegistry};
use crate::feed::{MachineFeed, Severity};
use crate::instructions::InstructionLibrary;

/// The curator status a removed package last gave one position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedStatus {
    pub level: Severity,
    /// `false` when no verified curator data was held at removal: the level is
    /// then a fail-closed default, not a curator signal.
    pub verified: bool,
    /// With `verified: false`, whether the feed had answered with data that
    /// failed verification since the install. Then the default is not only
    /// Orbit's own "no data" marker, and only that curator's newer verified
    /// word clears it. Absent in older records.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed_verification: bool,
    /// With `verified: false`, whether Orbit could not tell what the feed had
    /// said: this process held no answer from it since the install. Then the
    /// Caution is not proven to be "never verified" and holds like a verified
    /// status. Absent in older records.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unknown: bool,
}

/// Whether a package of the removed package's own curator, declaring the same
/// leaf but WITHOUT a feed, clears the retained status on its own. Yes only for
/// Orbit's own fail-closed default proven to mean "installed, polled, never
/// verified": no status recorded, or an unverified Caution with no failed
/// verification and not unknown. A verified curator status, a failed
/// verification, or an unknown (no answer held) keeps the hold.
pub fn twin_without_feed_clears(recorded: Option<RetainedStatus>) -> bool {
    recorded.is_none_or(|s| !s.verified && !s.failed_verification && !s.unknown)
}

/// A removed package, kept while its leaves can still run. Every field is
/// required and unknown fields are refused: a record that does not parse is
/// an unreadable record, which keeps every restriction.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetiredPackage {
    /// The record as installed, without its feed API key.
    pub package: InstalledPackage,
    pub removed_at_unix: i64,
    /// position_id → last curator status. A feed position with no entry here
    /// counts as blacklisted.
    pub last_status: BTreeMap<String, RetainedStatus>,
}

/// The on-disk shape of one safe's retired records.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetiredFile {
    pub records: Vec<RetiredPackage>,
}

impl RetiredPackage {
    pub fn new(
        mut package: InstalledPackage,
        last_status: BTreeMap<String, RetainedStatus>,
    ) -> Self {
        package.api_key = None;
        Self {
            package,
            removed_at_unix: chrono::Utc::now().timestamp(),
            last_status,
        }
    }
}

/// The curator status `pkg` gives each of its feed positions right now, from
/// its cached feed. Only data verified after `fresh_after` (the install time)
/// counts as verified; anything else is an unverified caution.
pub fn last_status(
    pkg: &InstalledPackage,
    chain_id: u64,
    feed: Option<&MachineFeed>,
    fresh_after: i64,
) -> BTreeMap<String, RetainedStatus> {
    let Some(section) = pkg.manifest.chain_section(chain_id) else {
        return BTreeMap::new();
    };
    if section.feed.is_none() {
        return BTreeMap::new();
    }
    let fresh = feed.filter(|f| {
        f.feed_absent.is_none() && f.last_success_unix.is_some_and(|t| t > fresh_after)
    });
    // Data that arrived and failed verification since the install.
    let failed = feed.is_some_and(|f| {
        f.last_verification_failure_unix
            .is_some_and(|t| t > fresh_after)
    });
    // Proven "installed, polled, never verified" only when this process reached
    // the curator since the install and holds no verified data at all, or the
    // curator says it serves no such feed. No cache entry, only failed polls,
    // or verified data from before the install leave it unknown.
    let known_empty = feed.is_some_and(|f| {
        f.feed_absent.is_some()
            || (f.last_success_unix.is_none()
                && f.last_contact_unix.is_some_and(|t| t > fresh_after))
    });
    section
        .positions
        .iter()
        .map(|p| {
            let pid = p.position_id.as_str();
            let status = match fresh {
                Some(f) if f.severities.contains_key(pid) || f.positions.contains_key(pid) => {
                    RetainedStatus {
                        // Left out by design is no caution; its last status stands.
                        level: if p.declares_no_market_data() {
                            f.last_severity_for(pid)
                        } else {
                            f.severity_for(pid)
                        },
                        verified: true,
                        failed_verification: false,
                        unknown: false,
                    }
                }
                // The feed answered and leaves the position out: a caution,
                // unless the package declares no curator data for it.
                Some(_) => RetainedStatus {
                    level: if p.declares_no_market_data() {
                        Severity::Normal
                    } else {
                        Severity::Caution
                    },
                    verified: true,
                    failed_verification: false,
                    unknown: false,
                },
                None => RetainedStatus {
                    level: Severity::Caution,
                    verified: false,
                    failed_verification: failed,
                    unknown: !known_empty,
                },
            };
            (p.position_id.clone(), status)
        })
        .collect()
}

/// Whether any leaf `pkg` speaks for is still in the root: one of its
/// positions, or an instruction whose verb it declares a direction or egress for.
pub fn still_rooted(pkg: &InstalledPackage, chain_id: u64, lib: &InstructionLibrary) -> bool {
    let rooted: BTreeSet<String> = lib.rooted_position_ids().into_iter().collect();
    if pkg
        .manifest
        .chain_section(chain_id)
        .is_some_and(|s| s.positions.iter().any(|p| rooted.contains(&p.position_id)))
    {
        return true;
    }
    let m = &pkg.manifest;
    let verbs: BTreeSet<&str> = m
        .egress
        .iter()
        .map(String::as_str)
        .chain(m.directions.keys().map(String::as_str))
        .collect();
    lib.iter().any(|a| {
        a.qualified_name
            .split('.')
            .nth(1)
            .is_some_and(|v| verbs.contains(v))
    })
}

/// A removed package's last curator status for one position, and the time
/// after which only a fresh verified status from the same package lifts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetainedClaim {
    pub package_id: String,
    pub status: RetainedStatus,
    /// `i64::MAX` while the package is not installed: its own feed cannot
    /// lift it.
    pub lift_after_unix: i64,
    /// Installed packages of the removed package's own curator (same id and
    /// signing key) with a feed on this chain that declare the same leaf. That
    /// curator's verified status for this very position, served after the
    /// package's lift time, replaces the claim ([`lifted`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub current_feeds: Vec<CurrentFeed>,
}

/// An installed feed package of the removed package's own curator that
/// declares the same leaf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CurrentFeed {
    pub package_id: String,
    /// The later of its install and the removal: only a verified answer
    /// after this lifts the removed package's claim.
    pub lift_after_unix: i64,
}

/// The installed packages, other than `retired` itself, of the SAME curator
/// (id and pinned signing key) that declare the root's leaf for `position_id`
/// exactly, by the one equivalence the removal check uses
/// ([`crate::compose::RecordLeaves::declares`]). Another curator's package
/// never speaks for the removed curator's status; with no record of the root,
/// nothing does.
fn declaring_same_leaf<'a>(
    retired: &InstalledPackage,
    position_id: &str,
    chain_id: u64,
    installed: &'a [InstalledPackage],
    record: Option<&crate::compose::RecordLeaves>,
) -> Vec<&'a InstalledPackage> {
    let Some(record) = record.filter(|r| r.chain_id() == chain_id) else {
        return Vec::new();
    };
    installed
        .iter()
        .filter(|i| i.package_id != retired.package_id)
        .filter(|i| {
            i.manifest.curator.id == retired.manifest.curator.id
                && i.manifest.curator.pubkey == retired.manifest.curator.pubkey
        })
        .filter(|i| {
            i.manifest.chain_section(chain_id).is_some_and(|s| {
                s.positions.iter().any(|q| {
                    q.position_id == position_id
                        && record
                            .declares(&crate::compose::package_leaf(&i.package_id, q), &s.config)
                })
            })
        })
        .collect()
}

/// Add every retired package to `prov`. Nothing is filtered here: a record
/// leaves only through [`prune_if_root_verified`], against the live root.
/// `installed` is the current install list, for the lift time.
pub fn apply(
    prov: &mut MachineProvenance,
    chain_id: u64,
    retired: &[RetiredPackage],
    installed: &[InstalledPackage],
) {
    apply_with(prov, chain_id, retired, installed, None);
}

/// [`apply`], with the loaded root's record: an installed package of the same
/// curator that declares a removed package's rooted leaf governs it.
pub fn apply_with(
    prov: &mut MachineProvenance,
    chain_id: u64,
    retired: &[RetiredPackage],
    installed: &[InstalledPackage],
    record: Option<&crate::compose::RecordLeaves>,
) {
    for r in retired {
        let pkg = &r.package;
        let m = &pkg.manifest;
        if !m.is_content_only() && m.chain_section(chain_id).is_none() {
            continue;
        }
        // A feed package still demands its feed: with the feed gone its
        // positions read as "no verified data", which holds increases. Added
        // beside a reinstalled version, so a new manifest cannot drop its claims.
        let section = m.chain_section(chain_id);
        let has_feed = section.is_some_and(|s| s.feed.is_some());
        let reference = PackageRef {
            package_id: pkg.package_id.clone(),
            has_feed,
            directions: m.directions.clone(),
            egress: m.egress.clone(),
        };
        if !prov.packages.contains(&reference) {
            prov.packages.push(reference.clone());
        }
        let reinstalled = installed.iter().find(|i| i.package_id == pkg.package_id);
        let lift_after_unix =
            reinstalled.map_or(i64::MAX, |i| i.installed_at_unix.max(r.removed_at_unix));
        if let Some(section) = section {
            for pos in &section.positions {
                // An installed package that declares this same leaf governs it
                // now. The removed package's feed, which can never answer again,
                // is then not demanded for it (its directions and egress still
                // apply), and the current feeds may lift its claim.
                let current: Vec<&InstalledPackage> = match reinstalled {
                    Some(_) => Vec::new(),
                    None => declaring_same_leaf(pkg, &pos.position_id, chain_id, installed, record),
                };
                let governor = if current.is_empty() {
                    reference.clone()
                } else {
                    PackageRef {
                        has_feed: false,
                        ..reference.clone()
                    }
                };
                let govs = prov.governors.entry(pos.position_id.clone()).or_default();
                if !govs.contains(&governor) {
                    govs.push(governor);
                }
                if !has_feed {
                    continue;
                }
                // A feed position without a recorded status is the strictest.
                let recorded = r.last_status.get(&pos.position_id).copied();
                let status = recorded.unwrap_or(RetainedStatus {
                    level: Severity::Blacklist,
                    verified: false,
                    failed_verification: false,
                    unknown: false,
                });
                let current_feeds: Vec<CurrentFeed> = current
                    .iter()
                    .filter(|i| {
                        i.manifest
                            .chain_section(chain_id)
                            .is_some_and(|s| s.feed.is_some())
                    })
                    .map(|i| CurrentFeed {
                        package_id: i.package_id.clone(),
                        lift_after_unix: i.installed_at_unix.max(r.removed_at_unix),
                    })
                    .collect();
                // Governed now only by the same curator's packages without a
                // feed: see [`twin_without_feed_clears`].
                if !current.is_empty()
                    && current_feeds.is_empty()
                    && twin_without_feed_clears(recorded)
                {
                    continue;
                }
                prov.retained
                    .entry(pos.position_id.clone())
                    .or_default()
                    .push(RetainedClaim {
                        package_id: pkg.package_id.clone(),
                        status,
                        lift_after_unix,
                        current_feeds,
                    });
            }
        }
        if !prov.retained_packages.contains(&pkg.package_id) {
            prov.retained_packages.push(pkg.package_id.clone());
        }
    }
}

/// [`apply`] the records stored for `machine`. When the installed list or the
/// retired records cannot be read, the safe is marked so that every position
/// is exit-only and every package harvest is refused until they read again.
pub fn apply_stored(
    prov: &mut MachineProvenance,
    packages: &PackageRegistry,
    machine: &str,
    chain_id: u64,
    record: Option<&crate::compose::RecordLeaves>,
) {
    let installed = packages.list(machine);
    let retired = packages.retired(machine);
    match (&installed, &retired) {
        (Ok(installed), Ok(retired)) => apply_with(prov, chain_id, retired, installed, record),
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!(machine, error = %e, "package records unreadable: restrictions held");
            prov.records_unreadable = Some(UNREADABLE_REASON.into());
        }
    }
}

/// Plain words for a position whose removed package's status is kept.
pub const REMOVED_REASON: &str = "The curator package for this position was removed, but the \
     position is still in the signed root, so its last curator status still applies";

/// Plain words for a removed package's position with no curator data.
pub const REMOVED_NO_DATA_REASON: &str = "The curator package for this position was removed, but \
     the position is still in the signed root, so no curator data arrives for it";

/// Whether `reason` is one of the held-restriction reasons above.
pub fn is_held_reason(reason: &str) -> bool {
    [REMOVED_REASON, REMOVED_NO_DATA_REASON, UNREADABLE_REASON].contains(&reason)
}

/// Plain words for the held state.
pub const UNREADABLE_REASON: &str = "Orbit cannot read this safe's package records, so it keeps \
     every package restriction in force: only exits run until the records can be read again";

/// The module's root as Orbit's built-in reference endpoints report it. The
/// list is compiled in (`kit_chain::public_rpcs_for`), never configuration.
/// `None` unless at least one answers and every one that answers agrees.
#[cfg(not(test))]
pub async fn reference_root(
    chain: &str,
    module: alloy::primitives::Address,
) -> Option<alloy::primitives::B256> {
    use alloy::providers::ProviderBuilder;
    let mut seen: Option<alloy::primitives::B256> = None;
    for url in crate::kit_chain::public_rpcs_for(chain) {
        let Ok(url) = url.parse() else { continue };
        let provider = ProviderBuilder::new().connect_client(crate::chain::pacing::client(url));
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::instructions::verify::fetch_onchain_root(&provider, module),
        )
        .await;
        if let Ok(Ok(root)) = read {
            match seen {
                Some(prev) if prev != root => return None,
                _ => seen = Some(root),
            }
        }
    }
    seen
}

/// Tests never reach the network: the reference answer is set per thread.
#[cfg(test)]
pub async fn reference_root(
    _chain: &str,
    _module: alloy::primitives::Address,
) -> Option<alloy::primitives::B256> {
    TEST_REFERENCE_ROOT.with(|r| *r.borrow())
}

#[cfg(test)]
thread_local! {
    pub static TEST_REFERENCE_ROOT: std::cell::RefCell<Option<alloy::primitives::B256>> =
        const { std::cell::RefCell::new(None) };
}

/// Prune the retired records none of whose leaves the root holds, but only
/// when the local root is proven to be the live one: the configured
/// connection AND the built-in reference endpoints both report the module's
/// root, non-zero, equal to the loaded rootfile's root. Any doubt keeps every
/// record.
pub fn prune_if_root_verified(
    packages: &PackageRegistry,
    machine: &str,
    chain_id: u64,
    lib: Option<&InstructionLibrary>,
    configured_root: Option<alloy::primitives::B256>,
    reference_root: Option<alloy::primitives::B256>,
) -> Vec<String> {
    let Some(lib) = lib.filter(|l| !l.is_placeholder()) else {
        return vec![];
    };
    let local = lib.root();
    let agreed = [configured_root, reference_root]
        .iter()
        .all(|r| r.is_some_and(|r| !r.is_zero() && r == local));
    if !agreed {
        return vec![];
    }
    match packages.prune_retired(machine, |r| still_rooted(&r.package, chain_id, lib)) {
        Ok(dropped) => dropped,
        Err(e) => {
            tracing::warn!(machine, error = %e, "could not prune removed packages");
            vec![]
        }
    }
}

/// Whether the claim's package, installed again, has had a verified full feed
/// response after the claim's lift time: that response decides every one of
/// its positions (served, or omitted and so caution), as for any package.
/// Anything else, including no cache entry, keeps the claim.
pub fn lifts(claim: &RetainedClaim, feed: Option<&MachineFeed>) -> bool {
    feed.is_some_and(|f| {
        f.feed_absent.is_none()
            && f.last_success_unix
                .is_some_and(|t| t > claim.lift_after_unix)
    })
}

/// Whether the claim on `position_id` lifts: its own package, installed
/// again, answered (see [`lifts`]), or a feed package of the same curator
/// declaring the same leaf ([`RetainedClaim::current_feeds`]) served a verified
/// status for THIS position in a full response after its lift time. Any other
/// poll, or a status for other positions only, lifts nothing. `feed_of` reads
/// the cached feed of a package.
pub fn lifted(
    claim: &RetainedClaim,
    position_id: &str,
    feed_of: impl Fn(&str) -> Option<MachineFeed>,
) -> bool {
    lifts(claim, feed_of(&claim.package_id).as_ref())
        || claim.current_feeds.iter().any(|g| {
            feed_of(&g.package_id).is_some_and(|f| {
                f.feed_absent.is_none()
                    && f.last_success_unix.is_some_and(|t| t > g.lift_after_unix)
                    && f.positions.contains_key(position_id)
                    && !f.first_absence_unix.contains_key(position_id)
            })
        })
}

/// The stricter of the live resolution and the removed-package claims on this
/// position. `lifted` says whether a claim's package spoke freshly since.
#[cfg(feature = "write")]
pub fn merge_retained(
    live: crate::policy::SeverityResolution,
    claims: &[RetainedClaim],
    unreadable: Option<&str>,
    lifted: impl Fn(&RetainedClaim) -> bool,
) -> crate::policy::SeverityResolution {
    use crate::policy::SeverityResolution as R;
    if let Some(reason) = unreadable {
        return R::Held {
            level: crate::policy::Severity::Blacklist,
            reason: reason.into(),
        };
    }
    let Some(r) = claims
        .iter()
        .filter(|c| !lifted(c))
        .map(|c| c.status)
        .max_by_key(|s| (s.level, s.verified))
    else {
        return live;
    };
    let level: crate::policy::Severity = r.level.into();
    let held = || R::Held {
        level,
        reason: REMOVED_REASON.into(),
    };
    if crate::policy::sources::rank(level) > crate::policy::sources::rank(live.level()) {
        return if r.verified {
            R::Curator(level)
        } else {
            held()
        };
    }
    match live {
        R::NoVerifiedData { .. } => R::Held {
            level: live.level(),
            reason: REMOVED_NO_DATA_REASON.into(),
        },
        other => other,
    }
}

/// The harvest refusal while this safe's package records cannot be read.
#[cfg(feature = "write")]
pub fn unreadable_refusal(
    prov: &MachineProvenance,
) -> Option<crate::policy::engine::HarvestRefusal> {
    prov.records_unreadable
        .as_ref()
        .map(|_| crate::policy::engine::HarvestRefusal {
            rule: "packages.records_unreadable",
            message: UNREADABLE_REASON.to_owned(),
        })
}

#[cfg(test)]
#[path = "retired_tests.rs"]
mod retired_tests;
