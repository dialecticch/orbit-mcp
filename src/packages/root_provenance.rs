//! Which package versions produced the safe's current on-chain root.
//!
//! `groupId` is part of the merkle leaf, so a package version that renumbers
//! it composes a different root for an identical venue set. This record links
//! a root to the packages that produced it so a change can be detected.
//!
//! It does NOT auto-recompose (the root cannot change without a signature) and
//! does NOT block (keeping the old root is legitimate). It reports, and states
//! the remedy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::packages::registry::InstalledPackage;

/// One package as it stood when the root was composed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposedPackage {
    pub package_id: String,
    pub version: String,
    /// JCS-canonical content hash. Compared INSTEAD of the version: a
    /// same-version republish changes the root just as surely as a bump.
    pub manifest_hash: String,
}

/// What produced a composed candidate. Only a matching live root establishes
/// that this record describes active permissions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootProvenance {
    pub machine: String,
    /// The root these packages composed to.
    pub root: String,
    pub composed_at_unix: i64,
    pub packages: Vec<ComposedPackage>,
    /// The owner-added targets composed into this root (`owner:<label>` →
    /// recipient in full). They have no package to hash, so they are named
    /// here as themselves; a later compose that would drop one is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owner_targets: Vec<ComposedOwnerTarget>,
}

/// One owner target as it went into a root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComposedOwnerTarget {
    pub label: String,
    /// Checksummed, in full.
    pub recipient: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

fn path_for(dir: &Path, machine: &str) -> PathBuf {
    dir.join(format!("{machine}.root.json"))
}

pub fn record(dir: &Path, prov: &RootProvenance) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| Error::Config(format!("root provenance dir: {e}")))?;
    let root = prov
        .root
        .parse::<alloy::primitives::B256>()
        .map_err(|_| Error::Config("invalid provenance root".into()))?;
    let body = serde_json::to_string_pretty(prov)
        .map_err(|e| Error::Config(format!("serialize root provenance: {e}")))?;
    // Keep earlier roots intact when another draft is composed or refused.
    // A unique temporary file makes concurrent candidate writes atomic too.
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(body.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(candidate_path(dir, &prov.machine, root))
        .map_err(|e| Error::Config(format!("write root provenance: {e}")))?;
    Ok(())
}

fn candidate_path(dir: &Path, machine: &str, root: alloy::primitives::B256) -> PathBuf {
    dir.join(format!("{machine}.{root:x}.root.json"))
}

/// A draft (or the legacy latest-composition file) is not active evidence by
/// itself. Callers must first independently establish the module's live root.
pub fn load_for_root(
    dir: &Path,
    machine: &str,
    observed_root: Option<alloy::primitives::B256>,
) -> Option<RootProvenance> {
    let root = observed_root?;
    [candidate_path(dir, machine, root), path_for(dir, machine)]
        .into_iter()
        .find_map(|path| {
            let raw = std::fs::read_to_string(path).ok()?;
            let prov: RootProvenance = serde_json::from_str(&raw).ok()?;
            (prov.machine == machine
                && prov.root.parse::<alloy::primitives::B256>().ok() == Some(root))
            .then_some(prov)
        })
}

/// Build the record for the packages that are about to compose a root.
pub fn snapshot(
    machine: &str,
    root: &str,
    installed: &[InstalledPackage],
    now: i64,
) -> RootProvenance {
    RootProvenance {
        machine: machine.to_string(),
        root: root.to_string(),
        composed_at_unix: now,
        owner_targets: Vec::new(),
        packages: installed
            .iter()
            .map(|p| ComposedPackage {
                package_id: p.package_id.clone(),
                version: p.version.clone(),
                // Never manufacture raw-byte provenance by reserializing a
                // typed legacy manifest. Empty means unverified, not a match.
                manifest_hash: p.content_hash.clone().unwrap_or_default(),
            })
            .collect(),
    }
}

/// What the comparison found. Ordering matters: `Unknown` is not `Match`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RootDrift {
    /// Every installed package is byte-identical to what composed this root.
    Match,
    /// A root exists but nothing recorded what produced it (for example a safe
    /// composed before this record existed).
    ///
    /// Reads as "cannot verify", NEVER as clean: absence of evidence is not a
    /// match.
    ProvenanceUnknown,
    /// At least one package differs from what composed the root.
    Drifted { changes: Vec<PackageChange> },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageChange {
    pub package_id: String,
    pub composed_with: Option<String>,
    pub installed_now: Option<String>,
    /// True when the version string is unchanged but the CONTENT is not (a
    /// republish under the same version).
    pub same_version_different_content: bool,
    /// The curator's own release note for the installed version, verbatim.
    pub curator_note: Option<String>,
}

/// Compare what is installed NOW against what composed the root.
pub fn compare(prov: Option<&RootProvenance>, installed: &[InstalledPackage]) -> RootDrift {
    let Some(prov) = prov else {
        return RootDrift::ProvenanceUnknown;
    };
    let was: BTreeMap<&str, &ComposedPackage> = prov
        .packages
        .iter()
        .map(|p| (p.package_id.as_str(), p))
        .collect();
    let now: BTreeMap<&str, &InstalledPackage> = installed
        .iter()
        .map(|p| (p.package_id.as_str(), p))
        .collect();

    let mut changes = Vec::new();
    let mut unknown = false;
    for (id, cur) in &now {
        // Only the STORED raw hash is comparable: a registry without
        // `content_hash` has none, and re-hashing the typed struct would report
        // drift when Orbit learns a manifest field the composing Orbit lacked.
        // With no stored hash the package is left out of `changes`.
        let Some(hash) = cur.content_hash.clone() else {
            unknown = true;
            continue;
        };
        if hash.is_empty() || was.get(id).is_some_and(|old| old.manifest_hash.is_empty()) {
            unknown = true;
            continue;
        }
        match was.get(id) {
            Some(old) if old.manifest_hash == hash => {}
            Some(old) => changes.push(PackageChange {
                package_id: (*id).to_string(),
                composed_with: Some(old.version.clone()),
                installed_now: Some(cur.version.clone()),
                same_version_different_content: old.version == cur.version,
                curator_note: cur.manifest.metadata.note.clone(),
            }),
            None => changes.push(PackageChange {
                package_id: (*id).to_string(),
                composed_with: None,
                installed_now: Some(cur.version.clone()),
                same_version_different_content: false,
                curator_note: cur.manifest.metadata.note.clone(),
            }),
        }
    }
    for (id, old) in &was {
        if !now.contains_key(id) {
            changes.push(PackageChange {
                package_id: (*id).to_string(),
                composed_with: Some(old.version.clone()),
                installed_now: None,
                same_version_different_content: false,
                curator_note: None,
            });
        }
    }
    if changes.is_empty() && unknown {
        RootDrift::ProvenanceUnknown
    } else if changes.is_empty() {
        RootDrift::Match
    } else {
        changes.sort_by(|a, b| a.package_id.cmp(&b.package_id));
        RootDrift::Drifted { changes }
    }
}

/// The operator-facing rendering. Never auto-recomposes, never blocks: the
/// root cannot change without a signature, and keeping the old one is
/// legitimate. It states what changed and what to do.
pub fn describe(drift: &RootDrift) -> Option<String> {
    match drift {
        RootDrift::Match => None,
        RootDrift::ProvenanceUnknown => Some(
            "Orbit cannot verify package provenance for this Safe's live root. The root read, \
             matching record, or raw manifest hashes are unavailable. Treat it as UNVERIFIED, \
             not as a match. Check the live root and installed package records; composing a \
             draft alone does not activate it. A recomposed root may be identical to the verified \
             live root, in which case no new owner signature is needed."
                .to_string(),
        ),
        RootDrift::Drifted { changes } => {
            let mut lines = vec![
                "installed packages have CHANGED since this safe's root was composed, so the \
                 on-chain root may no longer correspond to them:"
                    .to_string(),
            ];
            for c in changes {
                let what = match (&c.composed_with, &c.installed_now) {
                    (Some(was), Some(now)) if c.same_version_different_content => format!(
                        "{}: still version {now}, but its manifest CONTENT changed (republished) — a \
                         version match does not prove the bytes match",
                        c.package_id
                    ),
                    (Some(was), Some(now)) => {
                        format!("{}: composed with {was}, installed now {now}", c.package_id)
                    }
                    (None, Some(now)) => format!(
                        "{}: installed ({now}) AFTER the root was composed",
                        c.package_id
                    ),
                    (Some(was), None) => format!(
                        "{}: was composed in ({was}) but is no longer installed",
                        c.package_id
                    ),
                    (None, None) => c.package_id.clone(),
                };
                lines.push(format!("  - {what}"));
                // The curator's own words, verbatim.
                if let Some(note) = &c.curator_note {
                    lines.push(format!("    curator's note for this version: {note}"));
                }
            }
            lines.push(
                "REMEDY: run compose_root and have the owner sign setAllowedInstrRoot for the new \
                 root. Orbit will not recompose silently (the root cannot change without that \
                 signature) and does not block on this — keeping the current root is legitimate, \
                 but then the installed packages are not what it authorizes."
                    .to_string(),
            );
            Some(lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

    #[test]
    fn composing_another_candidate_does_not_replace_active_provenance() {
        use alloy::primitives::B256;
        let dir = tempfile::tempdir().unwrap();
        let a = B256::repeat_byte(1);
        let b = B256::repeat_byte(2);
        let old = vec![installed("dialectic/usd-yield", "1.0.0", None)];
        let new = vec![installed("dialectic/usd-yield", "2.0.0", None)];
        record(dir.path(), &snapshot("m", &format!("{a:#x}"), &old, 0)).unwrap();
        record(dir.path(), &snapshot("m", &format!("{b:#x}"), &new, 1)).unwrap();
        let active = load_for_root(dir.path(), "m", Some(a)).unwrap();
        assert!(matches!(
            compare(Some(&active), &new),
            RootDrift::Drifted { .. }
        ));
        assert!(load_for_root(dir.path(), "m", None).is_none());
        let activated = load_for_root(dir.path(), "m", Some(b)).unwrap();
        assert_eq!(compare(Some(&activated), &new), RootDrift::Match);
        assert!(load_for_root(dir.path(), "other", Some(a)).is_none());
    }

    #[test]
    fn legacy_latest_file_is_used_only_when_its_root_is_observed_live() {
        use alloy::primitives::B256;
        let dir = tempfile::tempdir().unwrap();
        let root = B256::repeat_byte(1);
        let p = snapshot("m", &format!("{root:#x}"), &[], 0);
        std::fs::write(path_for(dir.path(), "m"), serde_json::to_vec(&p).unwrap()).unwrap();
        assert!(load_for_root(dir.path(), "m", Some(root)).is_some());
        assert!(load_for_root(dir.path(), "m", Some(B256::repeat_byte(2))).is_none());
    }

    #[test]
    fn missing_raw_hashes_never_become_a_match() {
        let mut pkgs = vec![installed("dialectic/usd-yield", "1.0.0", None)];
        let known = snapshot("m", "0xroot", &pkgs, 0);
        pkgs[0].content_hash = None;
        assert_eq!(compare(Some(&known), &pkgs), RootDrift::ProvenanceUnknown);
        let missing = snapshot("m", "0xroot", &pkgs, 0);
        pkgs[0] = installed("dialectic/usd-yield", "1.0.0", None);
        assert_eq!(compare(Some(&missing), &pkgs), RootDrift::ProvenanceUnknown);
    }

    fn installed(id: &str, version: &str, note: Option<&str>) -> InstalledPackage {
        let mut v = demo_manifest(id, None);
        v["version"] = serde_json::json!(version);
        if let Some(n) = note {
            v["metadata"]["note"] = serde_json::json!(n);
        }
        sign_manifest(&mut v, VECTORS_KEY);
        InstalledPackage {
            package_id: id.to_string(),
            version: version.to_string(),
            installed_at_unix: 0,
            api_key: None,
            // From the RAW value, as a real install does: `compare` skips a
            // package with no stored hash.
            content_hash: crate::packages::raw_manifest_content_hash(&v),
            signed_manifest: None,
            manifest: serde_json::from_value(v).unwrap(),
        }
    }

    /// A safe composed before provenance was recorded has no record. That
    /// state must read as "cannot verify", never as clean.
    #[test]
    fn an_unrecorded_root_is_unverifiable_not_clean() {
        let pkgs = vec![installed("dialectic/usd-yield", "0.5.0", None)];
        let drift = compare(None, &pkgs);
        assert_eq!(drift, RootDrift::ProvenanceUnknown);
        assert_ne!(
            drift,
            RootDrift::Match,
            "absence of a record is not a match"
        );

        let msg = describe(&drift).expect("it must SAY something");
        assert!(msg.contains("cannot verify"), "{msg}");
        assert!(msg.contains("UNVERIFIED"), "{msg}");
        // ...and it must not imply a re-sign is needed: recomposing may
        // produce an identical root.
        assert!(msg.contains("may be identical"), "{msg}");
    }

    /// A version bump that renumbers groupId, which is in the merkle leaf, so
    /// the same venues compose to a different root. The curator's own note is
    /// surfaced VERBATIM.
    #[test]
    fn a_version_change_is_reported_with_the_curators_own_words() {
        let note = "groupIds renumbered vs 0.5.0 — composes to a DIFFERENT root for the same venue set; recomposition and a new owner root signature (setAllowedInstrRoot) required.";
        let before = vec![installed("dialectic/usd-yield", "0.5.0", None)];
        let prov = snapshot("m", "0xroot", &before, 0);

        let after = vec![installed("dialectic/usd-yield", "0.5.1", Some(note))];
        let drift = compare(Some(&prov), &after);
        let RootDrift::Drifted { changes } = &drift else {
            panic!("a version change must be detected: {drift:?}")
        };
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].composed_with.as_deref(), Some("0.5.0"));
        assert_eq!(changes[0].installed_now.as_deref(), Some("0.5.1"));
        assert!(!changes[0].same_version_different_content);

        let msg = describe(&drift).unwrap();
        assert!(
            msg.contains(note),
            "the curator's note must be verbatim, not paraphrased:\n{msg}"
        );
        assert!(
            msg.contains("setAllowedInstrRoot"),
            "the remedy must be stated: {msg}"
        );
        assert!(msg.contains("will not recompose silently"), "{msg}");
    }

    /// The comparison is on CONTENT HASH, not the version string: a
    /// same-version republish changes the root just as surely as a bump.
    #[test]
    fn a_same_version_republish_is_caught_by_the_hash() {
        let before = vec![installed("dialectic/usd-yield", "0.5.1", None)];
        let prov = snapshot("m", "0xroot", &before, 0);

        // Same version, different bytes.
        let after = vec![installed("dialectic/usd-yield", "0.5.1", Some("rebuilt"))];
        let RootDrift::Drifted { changes } = compare(Some(&prov), &after) else {
            panic!("a content change must be detected even at the same version")
        };
        assert!(changes[0].same_version_different_content);
        assert_eq!(changes[0].composed_with, changes[0].installed_now);

        // Byte-identical: no drift.
        assert_eq!(compare(Some(&prov), &before), RootDrift::Match);
        assert!(
            describe(&RootDrift::Match).is_none(),
            "a match says nothing"
        );
    }

    /// Install/remove after composing also breaks correspondence.
    #[test]
    fn packages_added_or_removed_after_composing_are_reported() {
        let before = vec![installed("dialectic/usd-yield", "0.5.1", None)];
        let prov = snapshot("m", "0xroot", &before, 0);

        let mut added = before.clone();
        added.push(installed("dialectic/eth-yield", "0.5.1", None));
        let RootDrift::Drifted { changes } = compare(Some(&prov), &added) else {
            panic!("a package installed after composing must be reported")
        };
        assert_eq!(changes.len(), 1);
        assert!(changes[0].composed_with.is_none());

        let RootDrift::Drifted { changes } = compare(Some(&prov), &[]) else {
            panic!("a package removed after composing must be reported")
        };
        assert!(changes[0].installed_now.is_none());
    }
}
