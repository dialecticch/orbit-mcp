//! Per-position provenance: which installed package(s) govern each position
//! on a machine, and therefore which curator feed supplies its severity,
//! staleness and market facts.
//!
//! - A position may have SEVERAL governors; every consumer merges
//!   MOST-CONSERVATIVE-WINS.
//! - Severity is SCOPED: curator A's severity binds only A's positions.
//! - A machine's legacy single `[safes.<m>.data_feed]` is modeled as one
//!   implicit package (`__legacy__`) governing every rootfile position.
//! - Positions governed only by content-only packages take their staleness
//!   from the on-chain oracle routes, never from a curator feed.
//! - Ungoverned positions (in the rootfile, in no installed package) keep the
//!   no-feed semantics: absence warnings, `require_market_data` still bites on
//!   increases.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{PackageManifest, registry::InstalledPackage};
use crate::instructions::direction::DirectionSource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageRef {
    pub package_id: String,
    /// Whether this package serves a feed on the machine's chain.
    pub has_feed: bool,
    /// The manifest's verb → risk-direction declarations (curator-signed).
    /// Carried on the ref so the policy pipeline can resolve an action's
    /// direction from the position's GOVERNING package without a registry
    /// round-trip; the compiled-in verb table is the fallback.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub directions: BTreeMap<String, String>,
    /// The manifest's `egress` verbs (value leaves the Safe), carried for the
    /// same reason as `directions`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub egress: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MachineProvenance {
    /// position_id → governing packages (machine's chain only).
    pub governors: BTreeMap<String, Vec<PackageRef>>,
    /// EVERY installed package on this machine's chain (position-governing,
    /// feed-less and content-only alike), for the MACHINE-LEVEL direction
    /// lookup a Harvest call needs: a harvest governs no position, so this list
    /// is keyed by the action VERB.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub packages: Vec<PackageRef>,
    /// Orbit's OWN composed leaves (owner-added transfer targets), keyed by the
    /// leaf's position id (decimal), read from the persisted caliber's
    /// `source: owner:<label>` positions. Policy classifies them from THIS map
    /// (`increase` by construction; a verb outside the closed egress set is
    /// refused, never neutral).
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub owner_leaves: BTreeMap<String, OwnerLeaf>,
    /// Installed package ids with a feed block on this chain.
    pub feed_packages: Vec<String>,
    /// Installed packages that DECLARE positions here but serve NO feed
    /// (`feed: none`): their staleness lives in the on-chain oracle routes, so a
    /// curator feed is never demanded for them, not even at machine level.
    pub feedless_packages: Vec<String>,
    /// Installed content-only package ids (no feed anywhere, no positions).
    pub content_only: Vec<String>,
    /// position_id → the last curator status each removed package gave it,
    /// kept until the live root drops the package's leaves.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub retained: BTreeMap<String, Vec<super::retired::RetainedClaim>>,
    /// Removed packages still governing leaves in the root.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub retained_packages: Vec<String>,
    /// The installed or retired package records could not be read, so every
    /// package restriction is held (exit-only, package harvests refused).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub records_unreadable: Option<String>,
    /// position_id → the installed packages whose signed manifest declares
    /// `market_data: "none"` for it: their feed's silence about it is not a
    /// caution, though a status they do serve for it still applies.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub no_market_data: BTreeMap<String, BTreeSet<String>>,
}

/// One owner-composed leaf, as provenance: the recipient the owner attested to
/// (in full), the label, and what moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerLeaf {
    pub label: String,
    pub recipient: alloy::primitives::Address,
    /// The token moved (`asset_address`), when the template names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<alloy::primitives::Address>,
}

/// Owner leaves from a persisted caliber: every position whose `source` is
/// `owner:<label>`, keyed by position id. A leaf whose `to` var does not parse
/// as an address is skipped WITH a warning naming it.
pub fn owner_leaves_of(doc: &crate::compose::CaliberDoc) -> BTreeMap<String, OwnerLeaf> {
    let mut out = BTreeMap::new();
    for p in &doc.positions {
        let Some(label) = crate::owner_targets::owner_label(&p.source) else {
            continue;
        };
        let recipient = match p
            .vars
            .get("to")
            .map(|s| s.parse::<alloy::primitives::Address>())
        {
            Some(Ok(a)) => a,
            _ => {
                tracing::warn!(
                    position_id = %p.position_id,
                    label,
                    to = ?p.vars.get("to"),
                    "owner leaf has no parseable `to` recipient — not registered as an owner leaf"
                );
                continue;
            }
        };
        let token = p
            .vars
            .get("asset_address")
            .and_then(|s| s.parse::<alloy::primitives::Address>().ok());
        out.insert(
            p.position_id.clone(),
            OwnerLeaf {
                label: label.to_string(),
                recipient,
                token,
            },
        );
    }
    out
}

/// How feed-derived policy (severity, staleness, exit-capacity facts) applies
/// to one position (or to the machine level, `position_id = None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedScope {
    /// Governed by ≥1 feed-bearing package: consult exactly these feeds,
    /// merging most-conservative-wins.
    Governed { feed_packages: Vec<String> },
    /// Governed only by content-only packages: staleness comes from the
    /// on-chain oracle routes — a curator feed must NOT be demanded.
    ContentOnlyGoverned,
    /// No installed package governs it (user-added / no packages at all):
    /// no-feed behavior, scoped to just these positions.
    Ungoverned,
}

/// Wire-shaped provenance for the whole server: machine → provenance.
pub type ProvenanceMap = BTreeMap<String, MachineProvenance>;

/// Build one safe's provenance from its installed packages. Governance is
/// PER PACKAGE and per declared position: a package governs exactly the
/// positions it declares and serves, nothing else.
pub fn build(
    chain_id: u64,
    _rootfile_position_ids: &[String],
    installed: &[InstalledPackage],
) -> MachineProvenance {
    let mut prov = MachineProvenance::default();

    for pkg in installed {
        let m = &pkg.manifest;
        // Content-only packages (no feed, no positions anywhere) still
        // declare `directions` / `egress` for the verbs their templates emit,
        // so they join the machine-level list. Everything else joins it only
        // when it declares this chain.
        let on_this_chain = m.chain_section(chain_id).is_some();
        if m.is_content_only() {
            prov.content_only.push(pkg.package_id.clone());
            prov.packages.push(PackageRef {
                package_id: pkg.package_id.clone(),
                has_feed: false,
                directions: m.directions.clone(),
                egress: m.egress.clone(),
            });
            continue;
        }
        if !on_this_chain {
            continue;
        }
        let section = m.chain_section(chain_id).expect("checked above");
        let has_feed = section.feed.is_some();
        if has_feed {
            prov.feed_packages.push(pkg.package_id.clone());
        } else {
            prov.feedless_packages.push(pkg.package_id.clone());
        }
        let r = PackageRef {
            package_id: pkg.package_id.clone(),
            has_feed,
            directions: m.directions.clone(),
            egress: m.egress.clone(),
        };
        prov.packages.push(r.clone());
        for pos in &section.positions {
            prov.governors
                .entry(pos.position_id.clone())
                .or_default()
                .push(r.clone());
            if pos.declares_no_market_data() {
                prov.no_market_data
                    .entry(pos.position_id.clone())
                    .or_default()
                    .insert(pkg.package_id.clone());
            }
        }
    }
    prov
}

/// What a set of manifests says about one instruction's risk direction.
///
/// Two packages that DISAGREE are not "no declaration": for an ordinary
/// position verb the caller may fall back to inference, but for a HARVEST call
/// the fallback is harmful (no direction is neutral, i.e. ungated), so the
/// caller must refuse. The variant carries both names and both directions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectionClaim {
    /// Every package that declares the verb agrees.
    Declared(crate::instructions::direction::Direction),
    /// No package declares the verb.
    Silent,
    /// Two packages declare different directions for the same verb.
    Conflict {
        a: String,
        a_says: crate::instructions::direction::Direction,
        b: String,
        b_says: crate::instructions::direction::Direction,
    },
}

/// Collect the manifests' claims about `qualified_name`'s direction over
/// `packages`. The one collector for the governors path and the machine-level
/// (Harvest) path, which differ only in handling [`DirectionClaim::Conflict`].
pub fn manifest_direction_claim(packages: &[PackageRef], qualified_name: &str) -> DirectionClaim {
    let mut resolved: Option<(String, crate::instructions::direction::Direction)> = None;
    for g in packages {
        let Some(d) = crate::instructions::direction::resolve_direction_declared_only(
            &g.directions,
            qualified_name,
        ) else {
            continue;
        };
        match &resolved {
            None => resolved = Some((g.package_id.clone(), d)),
            Some((first_pkg, first)) if *first != d => {
                return DirectionClaim::Conflict {
                    a: first_pkg.clone(),
                    a_says: *first,
                    b: g.package_id.clone(),
                    b_says: d,
                };
            }
            Some(_) => {}
        }
    }
    match resolved {
        Some((_, d)) => DirectionClaim::Declared(d),
        None => DirectionClaim::Silent,
    }
}

/// Resolve an instruction's manifest-declared risk direction for a governed
/// position: every governor that declares the verb must AGREE, or the
/// declaration is treated as absent (with a warn) and inference applies. (The
/// Harvest path does NOT use this: there a disagreement is a refusal, see
/// `pipeline::harvest_direction_claim`.)
pub fn manifest_direction_for(
    governors: &[PackageRef],
    qualified_name: &str,
) -> Option<crate::instructions::direction::Direction> {
    match manifest_direction_claim(governors, qualified_name) {
        DirectionClaim::Declared(d) => Some(d),
        DirectionClaim::Silent => None,
        DirectionClaim::Conflict { a, b, .. } => {
            tracing::warn!(
                instruction = qualified_name,
                a = %a,
                b = %b,
                "governing packages DISAGREE on this instruction's risk direction — declaration ignored, falling through to inference"
            );
            None
        }
    }
}

/// Which installed package (first in install order) lists this action's verb
/// under `egress`. Machine-level: an egress leaf governs no position. `None` =
/// no installed package calls this verb an egress.
pub fn egress_listed_by<'a>(packages: &'a [PackageRef], qualified_name: &str) -> Option<&'a str> {
    let verb = qualified_name.split('.').nth(1)?;
    packages
        .iter()
        .find(|p| p.egress.iter().any(|v| v == verb))
        .map(|p| p.package_id.as_str())
}

/// The resolution order for an instruction's risk direction, and its only
/// producer:
///
/// ```text
/// manifest `directions`  →  compiled table  →  name rule  →  (None: infer)
/// ```
///
/// A curator-signed declaration always wins. The compiled table answers for
/// verbs shipped before manifests carried `directions`. The name rule answers
/// only where nothing authoritative did, and only ever answers `Decrease`.
/// `None` means "nothing here knows": the caller falls back to effect
/// inference (policy) or refuses (compose).
///
/// Returns the SOURCE alongside the answer so callers can tell a declaration
/// from a reading.
pub fn resolve_direction(
    governors: &[PackageRef],
    qualified_name: &str,
) -> Option<(crate::instructions::direction::Direction, DirectionSource)> {
    if let Some(d) = manifest_direction_for(governors, qualified_name) {
        return Some((d, DirectionSource::Manifest));
    }
    if let Some(d) = crate::instructions::direction::declared_direction(qualified_name) {
        return Some((d, DirectionSource::Table));
    }
    crate::instructions::direction::name_rule_direction(qualified_name)
        .map(|d| (d, DirectionSource::NameRule))
}

impl MachineProvenance {
    pub fn governors_of(&self, position_id: &str) -> &[PackageRef] {
        self.governors
            .get(position_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Resolve the feed scope for a position (`Some(pid)`) or the machine
    /// level (`None`, e.g. swaps — no position of any package).
    pub fn scope(&self, position_id: Option<&str>) -> FeedScope {
        match position_id {
            Some(pid) => {
                let govs = self.governors_of(pid);
                // A package that declares no curator data for this position
                // does not demand its feed for it (see `status_only_feeds`).
                let feeds: Vec<String> = govs
                    .iter()
                    .filter(|g| g.has_feed && !self.declares_no_market_data(pid, &g.package_id))
                    .map(|g| g.package_id.clone())
                    .collect();
                if !feeds.is_empty() {
                    FeedScope::Governed {
                        feed_packages: feeds,
                    }
                } else if !govs.is_empty() {
                    FeedScope::ContentOnlyGoverned
                } else {
                    FeedScope::Ungoverned
                }
            }
            None => {
                if !self.feed_packages.is_empty() {
                    FeedScope::Governed {
                        feed_packages: self.feed_packages.clone(),
                    }
                } else if !self.content_only.is_empty() || !self.feedless_packages.is_empty() {
                    // Only feed-less/content-only packages are installed: the
                    // on-chain oracle routes carry staleness, and demanding a
                    // curator feed would gate machine-level actions on a feed
                    // that does not exist.
                    FeedScope::ContentOnlyGoverned
                } else {
                    FeedScope::Ungoverned
                }
            }
        }
    }

    /// Whether `package_id`'s signed manifest declares `market_data: "none"`
    /// for this position.
    pub fn declares_no_market_data(&self, position_id: &str, package_id: &str) -> bool {
        self.no_market_data
            .get(position_id)
            .is_some_and(|pkgs| pkgs.contains(package_id))
    }

    /// The feed-bearing governors of a position that declare no curator data
    /// for it. Their silence is not a caution and their feed is not demanded,
    /// but a status they DO serve for it still applies (strictest wins).
    pub fn status_only_feeds(&self, position_id: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for g in self.governors_of(position_id) {
            if g.has_feed
                && self.declares_no_market_data(position_id, &g.package_id)
                && !out.contains(&g.package_id)
            {
                out.push(g.package_id.clone());
            }
        }
        out
    }

    /// True when any installed source expects a curator feed for this scope.
    pub fn expects_feed(&self, position_id: Option<&str>) -> bool {
        matches!(
            self.scope(position_id),
            FeedScope::Governed { .. } | FeedScope::Ungoverned
        )
    }
}

/// Install-time cross-check of a package against the machine's rootfile.
#[derive(Debug, Clone, Serialize)]
pub struct CrossCheck {
    /// Package positions present in the machine's on-chain-rooted rootfile.
    pub governed: Vec<String>,
    /// Package positions NOT in the rootfile: not composed yet (subset use is
    /// legitimate; a fully absent set suggests a wrong machine).
    pub not_in_rootfile: Vec<String>,
    /// Rootfile positions no installed package governs (user-added extras).
    pub ungoverned_rootfile: Vec<String>,
}

/// What to tell the installer about package positions absent from the root.
///
/// `None` when there is nothing to say. On a machine that has never composed,
/// EVERY package position is absent and there is no root to re-compose, so the
/// wording states that state instead of asking for a re-compose.
pub fn positions_absent_from_root(rooted: bool, missing: &[String]) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    if !rooted {
        // A statement of where the safe is, not a warning about a gap. The count
        // is still named, and compose_root is the next step.
        return Some(format!(
            "this safe has no instruction root yet, so none of this package's {} position(s) is governed — that is the expected state of a newly provisioned Safe, not a problem with the install. `compose_root` builds the first root; the Safe OWNER then signs setAllowedInstrRoot. Positions: {}",
            missing.len(),
            missing.join(", ")
        ));
    }
    Some(format!(
        "{} package position(s) are NOT in this machine's rootfile (subset use is fine; if you expected them, re-compose in the Safe app and have the owner sign the new root): {}",
        missing.len(),
        missing.join(", ")
    ))
}

pub fn cross_check(
    rootfile_position_ids: &[String],
    prov: &MachineProvenance,
    pkg: &PackageManifest,
    chain_id: u64,
) -> CrossCheck {
    let rootfile: BTreeSet<&str> = rootfile_position_ids.iter().map(String::as_str).collect();
    let pkg_ids: Vec<&str> = pkg
        .chain_section(chain_id)
        .map(|s| s.positions.iter().map(|p| p.position_id.as_str()).collect())
        .unwrap_or_default();
    CrossCheck {
        governed: pkg_ids
            .iter()
            .filter(|p| rootfile.contains(**p))
            .map(|s| s.to_string())
            .collect(),
        not_in_rootfile: pkg_ids
            .iter()
            .filter(|p| !rootfile.contains(**p))
            .map(|s| s.to_string())
            .collect(),
        ungoverned_rootfile: rootfile_position_ids
            .iter()
            .filter(|pid| prov.governors_of(pid).is_empty())
            .cloned()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{registry::InstalledPackage, test_support::*, verify_manifest};

    fn install(v: &serde_json::Value) -> InstalledPackage {
        let m = verify_manifest(v).unwrap();
        InstalledPackage {
            package_id: m.package_id.clone(),
            version: m.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest: m,
            content_hash: None,
            signed_manifest: None,
        }
    }

    /// Two feed-bearing packages where pkg B's pos-b overlaps pkg A's pos-b.
    fn two_pkgs() -> (InstalledPackage, InstalledPackage) {
        let mut a = demo_manifest("dialectic/usd-yield", Some("http://a"));
        sign_manifest(&mut a, VECTORS_KEY);
        let mut b = demo_manifest("dialectic/eth-yield", Some("http://b"));
        // Rename B's positions, then overlap: B also governs usd-yield's pos-b.
        b["chains"]["8453"]["positions"][0]["positionId"] =
            serde_json::json!("dialectic/eth-yield-pos-a");
        b["chains"]["8453"]["positions"][1]["positionId"] =
            serde_json::json!("dialectic/usd-yield-pos-b");
        sign_manifest(&mut b, VECTORS_KEY);
        (install(&a), install(&b))
    }

    #[test]
    fn two_packages_governing_distinct_positions() {
        let (a, b) = two_pkgs();
        let prov = build(8453, &[], &[a, b]);
        let g = prov.governors_of("dialectic/usd-yield-pos-a");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].package_id, "dialectic/usd-yield");
        let g = prov.governors_of("dialectic/eth-yield-pos-a");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].package_id, "dialectic/eth-yield");
        assert_eq!(
            prov.feed_packages,
            vec!["dialectic/usd-yield", "dialectic/eth-yield"]
        );
    }

    /// The machine-level list a HARVEST call is judged against: EVERY installed
    /// package on the chain, both the strategy package (governs positions) and
    /// the content-only ops package (governs none, but declares `directions` +
    /// `egress`). A package declared for another chain only is NOT on it.
    #[test]
    fn the_machine_level_package_list_includes_content_only_and_excludes_other_chains() {
        let (a, _) = two_pkgs();
        let mut ops = content_only_manifest("dialectic/ops");
        ops["directions"] = serde_json::json!({ "transfer_to_address": "increase" });
        ops["egress"] = serde_json::json!(["transfer_to_address"]);
        sign_manifest(&mut ops, VECTORS_KEY);
        let mut elsewhere = demo_manifest("dialectic/base-only", Some("http://c"));
        // Declared for chain 1 only.
        let sec = elsewhere["chains"]["8453"].take();
        elsewhere["chains"] = serde_json::json!({ "1": sec });
        elsewhere["metadata"]["chains"] = serde_json::json!([1]);
        sign_manifest(&mut elsewhere, VECTORS_KEY);
        let prov = build(8453, &[], &[a, install(&ops), install(&elsewhere)]);
        let ids: Vec<&str> = prov
            .packages
            .iter()
            .map(|p| p.package_id.as_str())
            .collect();
        assert_eq!(ids, ["dialectic/usd-yield", "dialectic/ops"], "{ids:?}");
        let ops_ref = prov
            .packages
            .iter()
            .find(|p| p.package_id == "dialectic/ops")
            .unwrap();
        assert_eq!(ops_ref.egress, ["transfer_to_address"]);
        assert_eq!(ops_ref.directions["transfer_to_address"], "increase");
        assert_eq!(prov.content_only, ["dialectic/ops"]);
        assert_eq!(
            egress_listed_by(&prov.packages, "ops.transfer_to_address.USDC"),
            Some("dialectic/ops")
        );
        assert_eq!(egress_listed_by(&prov.packages, "merkl.claim.USDC"), None);
        // The ops package governs no position — the governors path cannot
        // answer for its verbs; the machine-level path can.
        assert!(
            prov.governors
                .values()
                .flatten()
                .all(|g| g.package_id != "dialectic/ops")
        );
        assert_eq!(
            manifest_direction_claim(&prov.packages, "ops.transfer_to_address.USDC"),
            DirectionClaim::Declared(crate::instructions::direction::Direction::Increase)
        );
    }

    #[test]
    fn overlap_position_has_two_governors() {
        let (a, b) = two_pkgs();
        let prov = build(8453, &[], &[a, b]);
        let g = prov.governors_of("dialectic/usd-yield-pos-b");
        assert_eq!(g.len(), 2, "overlapping venue is governed by both packages");
        match prov.scope(Some("dialectic/usd-yield-pos-b")) {
            FeedScope::Governed { feed_packages } => {
                assert_eq!(
                    feed_packages,
                    vec!["dialectic/usd-yield", "dialectic/eth-yield"]
                );
            }
            other => panic!("expected Governed, got {other:?}"),
        }
    }

    /// ONLY a package that declares a position may govern it: a standalone
    /// `[data_feed]` is not an implicit governor of the whole rootfile.
    #[test]
    fn only_declaring_packages_govern_a_position() {
        let mut v = demo_manifest("dialectic/usd-yield", Some("http://feed"));
        sign_manifest(&mut v, VECTORS_KEY);
        let installed = [install(&v)];
        let declared = "dialectic/usd-yield-pos-a".to_string();
        let foreign = "someone-elses-pos".to_string();
        let prov = build(8453, &[declared.clone(), foreign.clone()], &installed);

        // The package's own declared position: governed by it, and ONLY it.
        let g = prov.governors_of(&declared);
        assert_eq!(g.len(), 1, "{g:?}");
        assert_eq!(g[0].package_id, "dialectic/usd-yield");

        // A rootfile position the package does NOT declare has NO governor —
        // no feed gets to vote `caution` on data it never served.
        assert!(
            prov.governors_of(&foreign).is_empty(),
            "{:?}",
            prov.governors_of(&foreign)
        );
        assert_eq!(prov.scope(Some(&foreign)), FeedScope::Ungoverned);
    }

    #[test]
    fn content_only_scope() {
        let mut v = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut v, VECTORS_KEY);
        let prov = build(8453, &["user-pos".to_string()], &[install(&v)]);
        // Machine level: only a content-only package installed ⇒ exempt.
        assert_eq!(prov.scope(None), FeedScope::ContentOnlyGoverned);
        assert!(!prov.expects_feed(None));
        // But a rootfile position is NOT governed by the content-only package
        // (it has no positions) ⇒ ungoverned, keeps require_market_data bite.
        assert_eq!(prov.scope(Some("user-pos")), FeedScope::Ungoverned);
        assert!(prov.expects_feed(Some("user-pos")));
    }

    #[test]
    fn ungoverned_position_scope() {
        let (a, _) = two_pkgs();
        let prov = build(8453, &[], &[a]);
        assert_eq!(prov.scope(Some("user-added-pos")), FeedScope::Ungoverned);
        assert!(prov.expects_feed(Some("user-added-pos")));
    }

    #[test]
    fn machine_scope_with_mixed_packages() {
        let (a, _) = two_pkgs();
        let mut c = content_only_manifest("dialectic/starter-kit");
        sign_manifest(&mut c, VECTORS_KEY);
        let prov = build(8453, &[], &[a, install(&c)]);
        // Machine level consults every feed-bearing package's feed.
        assert_eq!(
            prov.scope(None),
            FeedScope::Governed {
                feed_packages: vec!["dialectic/usd-yield".to_string()]
            }
        );
        assert_eq!(prov.content_only, vec!["dialectic/starter-kit"]);
    }

    #[test]
    fn cross_check_reports_not_composed_and_ungoverned() {
        let (a, _) = two_pkgs();
        let manifest = a.manifest.clone();
        // Rootfile has pos-a (composed) + a user extra; pos-b was NOT composed.
        let roots = vec![
            "dialectic/usd-yield-pos-a".to_string(),
            "user-extra".to_string(),
        ];
        let prov = build(8453, &roots, &[a]);
        let cc = cross_check(&roots, &prov, &manifest, 8453);
        assert_eq!(cc.governed, vec!["dialectic/usd-yield-pos-a"]);
        assert_eq!(cc.not_in_rootfile, vec!["dialectic/usd-yield-pos-b"]);
        assert_eq!(cc.ungoverned_rootfile, vec!["user-extra"]);
    }

    /// The blank-slate path (no rootfile yet).
    mod absent_from_root_wording {
        use super::*;

        const MISSING: [&str; 2] = ["pos-a", "pos-b"];

        fn missing() -> Vec<String> {
            MISSING.iter().map(|s| s.to_string()).collect()
        }

        /// A machine that has never composed is not told its positions are
        /// absent from a rootfile it does not have, nor to RE-compose.
        #[test]
        fn an_unrooted_machine_is_not_told_to_re_compose() {
            let w = positions_absent_from_root(false, &missing()).expect("something to say");
            assert!(
                !w.contains("re-compose"),
                "there is no root to RE-compose: {w}"
            );
            assert!(
                !w.contains("new root"),
                "a first root is not a NEW one: {w}"
            );
            assert!(
                w.contains("no instruction root yet"),
                "say the actual state: {w}"
            );
            assert!(
                w.contains("compose_root"),
                "and name the actual next step: {w}"
            );
            // The positions are still named.
            assert!(w.contains("pos-a") && w.contains("pos-b"), "{w}");
        }

        /// EVERY string this function can return carries no run-together
        /// whitespace: asserts the property over the whole output space.
        #[test]
        fn no_message_this_function_returns_carries_run_together_whitespace() {
            for rooted in [true, false] {
                for missing in [vec![], missing(), vec!["only-one".to_string()]] {
                    let Some(w) = positions_absent_from_root(rooted, &missing) else {
                        continue;
                    };
                    assert!(
                        !w.contains("  "),
                        "rooted={rooted}: a message a human reads must not carry run-together \
                         whitespace: {w:?}"
                    );
                    assert!(
                        !w.contains('\n'),
                        "rooted={rooted}: nor stray newlines: {w:?}"
                    );
                }
            }
        }

        /// The rooted case keeps the subset wording.
        #[test]
        fn a_rooted_machine_keeps_the_subset_wording() {
            let w = positions_absent_from_root(true, &missing()).expect("something to say");
            assert!(w.contains("re-compose"), "{w}");
            assert!(w.contains("subset use is fine"), "{w}");
        }

        /// Nothing missing, nothing said, in EITHER state.
        #[test]
        fn nothing_absent_says_nothing() {
            assert!(positions_absent_from_root(true, &[]).is_none());
            assert!(positions_absent_from_root(false, &[]).is_none());
        }
    }

    /// The manifest is the direction authority for governed positions: a
    /// declared verb resolves, an undeclared one is None (the caller falls back
    /// to the table / inference), and two governors DISAGREEING falls through
    /// to inference rather than picking a side.
    #[test]
    fn manifest_direction_resolves_and_disagreement_falls_through() {
        use crate::instructions::direction::Direction;
        let gov = |pkg: &str, pairs: &[(&str, &str)]| PackageRef {
            package_id: pkg.into(),
            has_feed: true,
            directions: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            egress: vec![],
        };
        // Declared: a NOVEL verb no compiled-in table knows.
        let govs = vec![gov("a/pkg", &[("unstake_points", "decrease")])];
        assert_eq!(
            manifest_direction_for(&govs, "novel.unstake_points.USDC"),
            Some(Direction::Decrease),
            "a manifest-declared novel verb resolves with NO .rs edit"
        );
        // Undeclared verb → None.
        assert_eq!(
            manifest_direction_for(&govs, "novel.stake_points.USDC"),
            None
        );
        // Agreement across governors is fine.
        let both = vec![
            gov("a/pkg", &[("unstake_points", "decrease")]),
            gov("b/pkg", &[("unstake_points", "decrease")]),
        ];
        assert_eq!(
            manifest_direction_for(&both, "novel.unstake_points.USDC"),
            Some(Direction::Decrease)
        );
        // Disagreement → None (inference), never a silent winner.
        let split = vec![
            gov("a/pkg", &[("unstake_points", "decrease")]),
            gov("b/pkg", &[("unstake_points", "increase")]),
        ];
        assert_eq!(
            manifest_direction_for(&split, "novel.unstake_points.USDC"),
            None
        );
        // An unrecognized direction string is ignored, not guessed.
        let junk = vec![gov("a/pkg", &[("unstake_points", "sideways")])];
        assert_eq!(
            manifest_direction_for(&junk, "novel.unstake_points.USDC"),
            None
        );
    }
}
