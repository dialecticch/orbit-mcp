//! Local installed-package registry: Orbit's durable record of which packages
//! each machine runs (id, version, the verified manifest snapshot and an
//! optional per-subscriber feed API key). One JSON file per machine under
//! `~/.orbit/packages/`, written atomically (tmp + rename). A local file only,
//! no chain interaction.
//!
//! Orbit cross-checks the package's position_ids against the machine's
//! on-chain-rooted rootfile (see `provenance::cross_check`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

use super::PackageManifest;
use crate::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledPackage {
    pub package_id: String,
    /// Exact installed version (pinned: catalog updates are surfaced as
    /// `update_available`, never auto-adopted).
    pub version: String,
    pub installed_at_unix: i64,
    /// Per-subscriber feed API key, sent as `Authorization: Bearer` to the
    /// feed.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Verified manifest snapshot at install time (includes the parsed
    /// `subscription` block).
    pub manifest: PackageManifest,
    /// Content hash over the manifest's CANONICAL RAW BYTES, captured at
    /// install (`packages::raw_manifest_content_hash`).
    ///
    /// Persisted rather than recomputed: re-hashing the TYPED struct changes
    /// the answer whenever Orbit learns a new field.
    ///
    /// `None` for older records. Provenance treats that as "cannot compare",
    /// never as agreement.
    #[serde(default)]
    pub content_hash: Option<String>,
    /// The curator-signed manifest exactly as the catalog served it, kept so
    /// every later use can verify it again against the pinned curator key.
    ///
    /// `None` for older records: those are
    /// [`InstallTrust::NeedsReverification`], never used as a source of
    /// execution facts until installed again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_manifest: Option<String>,
}

/// Whether an installed record may supply facts to an execution.
#[derive(Debug, Clone)]
pub enum InstallTrust {
    /// Its signed bytes verified again, just now, against the pinned key.
    /// Carries the manifest parsed from THOSE bytes.
    Pinned(Box<PackageManifest>),
    /// Recorded without its signed bytes, so it cannot be checked against the
    /// pin. Installing it again fixes that.
    NeedsReverification,
    /// Its signed bytes do not verify against the pin (unpinned or self-signed
    /// curator, a rotated pin, or a record that does not match its bytes).
    Untrusted(String),
}

impl InstalledPackage {
    /// Verify this record's stored signed bytes again against the pin. The
    /// one check every execution-feeding use of installed manifests makes.
    pub fn pinned_trust(&self, trusted: &BTreeMap<String, Address>) -> InstallTrust {
        let Some(raw) = self.signed_manifest.as_deref() else {
            return InstallTrust::NeedsReverification;
        };
        let value: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(_) => return InstallTrust::Untrusted("stored signed manifest is not JSON".into()),
        };
        match super::verify_manifest_pinned(&value, trusted) {
            Ok(m) if m.package_id == self.package_id && m.version == self.version => {
                InstallTrust::Pinned(Box::new(m))
            }
            Ok(_) => InstallTrust::Untrusted(
                "stored signed manifest names a different package or version".into(),
            ),
            Err(e) => InstallTrust::Untrusted(e.to_string()),
        }
    }
}

/// The catalog's signed bytes for `pkg`, if they are exactly what `pkg`
/// recorded (id, version, content hash) and verify against the pin.
fn matching_signed_bytes(
    pkg: &InstalledPackage,
    catalog: &super::catalog::Catalog,
    trusted: &BTreeMap<String, Address>,
) -> Option<String> {
    let recorded_hash = pkg.content_hash.as_deref()?;
    let raw = catalog.raw_manifests.get(&pkg.package_id)?;
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    if super::raw_manifest_content_hash(&value).as_deref() != Some(recorded_hash) {
        return None;
    }
    let m = super::verify_manifest_pinned(&value, trusted).ok()?;
    (m.package_id == pkg.package_id && m.version == pkg.version).then(|| raw.clone())
}

/// The installed packages split by [`InstalledPackage::pinned_trust`].
/// `manifests` are the only ones an execution may take facts from.
#[derive(Debug, Default)]
pub struct PinnedInstalls {
    pub manifests: Vec<PackageManifest>,
    /// Records without signed bytes, with their stored (unverifiable) manifest,
    /// so a consumer can say which one would have mattered and what to do.
    pub needs_reverification: Vec<InstalledPackage>,
    /// package_id → why its bytes do not verify against the pin.
    pub untrusted: Vec<(String, String)>,
}

impl PinnedInstalls {
    pub fn of<'a>(
        installed: impl IntoIterator<Item = &'a InstalledPackage>,
        trusted: &BTreeMap<String, Address>,
    ) -> Self {
        let mut out = Self::default();
        for p in installed {
            match p.pinned_trust(trusted) {
                InstallTrust::Pinned(m) => out.manifests.push(*m),
                InstallTrust::NeedsReverification => out.needs_reverification.push(p.clone()),
                InstallTrust::Untrusted(why) => out.untrusted.push((p.package_id.clone(), why)),
            }
        }
        out
    }
}

/// The sentence for records that must be installed again before Orbit takes
/// execution facts from them, with the next step. Installing again re-fetches
/// the package from the catalog, checks it against the pinned curator and keeps
/// its signed copy; it changes nothing on the Safe.
pub fn reverification_message(package_ids: &[&str]) -> String {
    debug_assert!(!package_ids.is_empty());
    let names = package_ids
        .iter()
        .map(|id| format!("`{id}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{names} was installed by an earlier version of Orbit and needs to be checked again \
         before Orbit uses it for this. {REVERIFY_NEXT} for {names} on this Safe again. It \
         needs no signature from you and changes nothing on your Safe."
    )
}

/// The `next` step every [`reverification_message`] carries.
pub const REVERIFY_NEXT: &str = "Next: run install_package";

/// `msg` is a [`reverification_message`]: a check-again step, not a refusal
/// of the package itself.
pub fn is_reverification(msg: &str) -> bool {
    msg.contains(REVERIFY_NEXT)
}

#[derive(Debug)]
pub struct PackageRegistry {
    dir: PathBuf,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct MachineFile {
    packages: Vec<InstalledPackage>,
}

impl PackageRegistry {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Serialize the complete read/modify/replace, across independent handles
    /// and processes. Never lock the JSON inode: atomic replacement changes it.
    /// Shape shared with `pending_collect::store` (see `local_store`).
    fn mutation_lock(&self, machine: &str) -> Result<std::fs::File> {
        super::local_store::mutation_lock(&self.dir, machine)
    }

    // Machine names come from config section keys; `local_store` keeps the
    // filename tame. Test-only: `read`/`write` go through `local_store`, which
    // computes the same path itself.
    #[cfg(test)]
    fn path(&self, machine: &str) -> PathBuf {
        super::local_store::json_path(&self.dir, machine)
    }

    fn read(&self, machine: &str) -> Result<MachineFile> {
        super::local_store::read_json(&self.dir, machine, |path, e| {
            Error::Config(format!(
                "installed-package registry {} is corrupt: {e}",
                path.display()
            ))
        })
    }

    fn write(&self, machine: &str, file: &MachineFile) -> Result<()> {
        // These records carry the curator API key: created 0600 in a 0700
        // directory, at creation rather than by a follow-up chmod, because the
        // atomic write's temp file holds the same secret.
        // (`local_store::write_json`, shared with `pending_collect::store`.)
        super::local_store::write_json(&self.dir, machine, file)
    }

    pub fn list(&self, machine: &str) -> Result<Vec<InstalledPackage>> {
        // Atomic rename means readers see either complete committed version.
        Ok(self.read(machine)?.packages)
    }

    /// Register (or replace, for a version change) a package on a machine.
    ///
    /// The replace is not a truncate. `api_key`:
    ///   `None`      -> not supplied: KEEP the stored credential
    ///   `Some("")`  -> explicitly cleared: store nothing
    ///   `Some(k)`   -> explicitly supplied: replace
    ///
    /// Done here because this is the choke point every caller passes through.
    pub fn install(&self, machine: &str, mut pkg: InstalledPackage) -> Result<()> {
        let _guard = self.mutation_lock(machine)?;
        let mut file = self.read(machine)?;
        if pkg.api_key.is_none() {
            // Carry the working credential across the upsert.
            if let Some(prev) = file
                .packages
                .iter()
                .find(|p| p.package_id == pkg.package_id)
            {
                pkg.api_key = prev.api_key.clone();
            }
        } else if pkg.api_key.as_deref() == Some("") {
            // An explicit empty value is a deliberate clear, not a mistake.
            pkg.api_key = None;
        }
        file.packages.retain(|p| p.package_id != pkg.package_id);
        // A retired record of this id stays: reinstalling never lowers it.
        file.packages.push(pkg);
        file.packages
            .sort_by(|a, b| a.package_id.cmp(&b.package_id));
        self.write(machine, &file)
    }

    /// Completes records written without signed bytes from a catalog Orbit has
    /// ALREADY read, when and only when the catalog's signed manifest is the
    /// same package, the same version and the same recorded content hash, and
    /// it verifies against the pinned curator key. Nothing else about the
    /// record changes. A record with no recorded content hash is left as it is.
    /// Returns the package ids that were completed.
    ///
    /// Never called on a send path; it reads no network itself.
    pub fn reverify_from_catalog(
        &self,
        machine: &str,
        catalog: &super::catalog::Catalog,
        trusted: &BTreeMap<String, Address>,
    ) -> Result<Vec<String>> {
        // Cheap unlocked look first: almost always there is nothing to do.
        if !self
            .read(machine)?
            .packages
            .iter()
            .any(|p| p.signed_manifest.is_none())
        {
            return Ok(vec![]);
        }
        let _guard = self.mutation_lock(machine)?;
        let mut file = self.read(machine)?;
        let mut healed = Vec::new();
        for pkg in file
            .packages
            .iter_mut()
            .filter(|p| p.signed_manifest.is_none())
        {
            if let Some(raw) = matching_signed_bytes(pkg, catalog, trusted) {
                pkg.signed_manifest = Some(raw);
                healed.push(pkg.package_id.clone());
            }
        }
        if !healed.is_empty() {
            self.write(machine, &file)?;
        }
        Ok(healed)
    }

    /// Deletes with no retired record. Test-only: production removal is
    /// [`Self::retire`].
    #[cfg(test)]
    pub fn remove(&self, machine: &str, package_id: &str) -> Result<InstalledPackage> {
        let _guard = self.mutation_lock(machine)?;
        let mut file = self.read(machine)?;
        let idx = file
            .packages
            .iter()
            .position(|p| p.package_id == package_id)
            .ok_or_else(|| Error::PackageNotInstalled {
                machine: machine.to_string(),
                package_id: package_id.to_string(),
            })?;
        let removed = file.packages.remove(idx);
        self.write(machine, &file)?;
        Ok(removed)
    }

    /// The retired records live in their own file, beside the installed list,
    /// so a rewrite of the installed list can never drop them.
    fn retired_path(&self, machine: &str) -> PathBuf {
        self.dir
            .join("retired")
            .join(format!("{}.json", super::local_store::safe_stem(machine)))
    }

    /// Only a file that does not exist reads as "no retired records". Any
    /// other read or parse failure is an error, so the caller keeps every
    /// restriction (fail closed).
    fn read_retired(&self, machine: &str) -> Result<Vec<super::retired::RetiredPackage>> {
        let path = self.retired_path(machine);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => {
                return Err(Error::Config(format!(
                    "removed-package records {} could not be read: {e}",
                    path.display()
                )));
            }
        };
        serde_json::from_str::<super::retired::RetiredFile>(&raw)
            .map(|f| f.records)
            .map_err(|e| {
                Error::Config(format!(
                    "removed-package records {} are corrupt: {e}",
                    path.display()
                ))
            })
    }

    fn write_retired(
        &self,
        machine: &str,
        records: Vec<super::retired::RetiredPackage>,
    ) -> Result<()> {
        let path = self.retired_path(machine);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            crate::perms::harden_dir(parent)?;
        }
        let body = serde_json::to_string_pretty(&super::retired::RetiredFile { records })
            .map_err(|e| Error::Config(e.to_string()))?;
        crate::perms::write_private(&path, body.as_bytes())?;
        Ok(())
    }

    /// Remove an installed package and keep it as retired, with the curator
    /// status it last gave, until no leaf it speaks for is in the verified live
    /// root. The retired record is written FIRST: a failure after it leaves the
    /// package both installed and retired (stricter), never removed without a
    /// record.
    pub fn retire(
        &self,
        machine: &str,
        package_id: &str,
        last_status: impl FnOnce(&InstalledPackage) -> BTreeMap<String, super::retired::RetainedStatus>,
    ) -> Result<InstalledPackage> {
        let _guard = self.mutation_lock(machine)?;
        let mut file = self.read(machine)?;
        let mut retired = self.read_retired(machine)?;
        let idx = file
            .packages
            .iter()
            .position(|p| p.package_id == package_id)
            .ok_or_else(|| Error::PackageNotInstalled {
                machine: machine.to_string(),
                package_id: package_id.to_string(),
            })?;
        let removed = file.packages.remove(idx);
        let status = last_status(&removed);
        // Earlier records of this id keep their claims, except where this
        // install's own verified feed has spoken since: that status replaces
        // theirs (never a gap, which would read as the strictest).
        for r in retired
            .iter_mut()
            .filter(|r| r.package.package_id == package_id)
        {
            for (pid, old) in r.last_status.iter_mut() {
                if let Some(new) = status.get(pid).filter(|s| s.verified) {
                    *old = *new;
                }
            }
        }
        retired.push(super::retired::RetiredPackage::new(removed.clone(), status));
        self.write_retired(machine, retired)?;
        self.write(machine, &file)?;
        Ok(removed)
    }

    /// Removed packages kept until the verified live root drops their leaves.
    /// `Err` when the records cannot be read: never "none".
    pub fn retired(&self, machine: &str) -> Result<Vec<super::retired::RetiredPackage>> {
        self.read_retired(machine)
    }

    /// Drop the retired records `keep` rejects. Returns their ids. A failure
    /// keeps every record.
    pub fn prune_retired(
        &self,
        machine: &str,
        keep: impl Fn(&super::retired::RetiredPackage) -> bool,
    ) -> Result<Vec<String>> {
        let _guard = self.mutation_lock(machine)?;
        let mut retired = self.read_retired(machine)?;
        let mut dropped = Vec::new();
        retired.retain(|r| {
            let k = keep(r);
            if !k {
                dropped.push(r.package.package_id.clone());
            }
            k
        });
        if !dropped.is_empty() {
            self.write_retired(machine, retired)?;
        }
        Ok(dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{test_support::*, verify_manifest};

    fn installed(package_id: &str, version: &str) -> InstalledPackage {
        let mut v = demo_manifest(package_id, Some("http://127.0.0.1:1"));
        v["version"] = serde_json::json!(version);
        sign_manifest(&mut v, VECTORS_KEY);
        InstalledPackage {
            package_id: package_id.to_string(),
            version: version.to_string(),
            installed_at_unix: 1_753_000_000,
            api_key: Some("k-123".into()),
            manifest: verify_manifest(&v).unwrap(),
            content_hash: None,
            signed_manifest: None,
        }
    }

    #[test]
    fn install_persists_and_lists() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().join("packages"));
        reg.install("mini", installed("dialectic/usd-yield", "1.0.0"))
            .unwrap();
        reg.install("mini", installed("dialectic/eth-yield", "1.0.0"))
            .unwrap();
        let listed = reg.list("mini").unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].package_id, "dialectic/eth-yield"); // sorted
        assert!(reg.list("other-machine").unwrap().is_empty());
    }

    /// A bare version upgrade (no `api_key` supplied) keeps the stored
    /// credential: an unauthenticated feed ingests no market data and every
    /// position goes `missing_from_feed`.
    #[test]
    fn an_upgrade_that_supplies_no_api_key_keeps_the_working_one() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().join("packages"));

        let mut with_key = installed("dialectic/borrow", "0.9.0");
        with_key.api_key = Some("k-live".into());
        reg.install("m", with_key).unwrap();

        // A bare upgrade: no api_key supplied.
        let mut upgrade = installed("dialectic/borrow", "0.9.1");
        upgrade.api_key = None;
        reg.install("m", upgrade).unwrap();

        let after = reg.list("m").unwrap();
        assert_eq!(after.len(), 1, "still one record");
        assert_eq!(after[0].version, "0.9.1", "the upgrade landed");
        assert_eq!(
            after[0].api_key.as_deref(),
            Some("k-live"),
            "the working credential must survive an upsert that did not mention it — silently \
             discarding it while reporting success is the defect"
        );
    }

    /// An explicit key REPLACES, and an explicit empty value CLEARS.
    #[test]
    fn an_explicit_key_replaces_and_an_explicit_empty_clears() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().join("packages"));

        let mut first = installed("dialectic/borrow", "0.9.0");
        first.api_key = Some("k-old".into());
        reg.install("m", first).unwrap();

        let mut rotated = installed("dialectic/borrow", "0.9.0");
        rotated.api_key = Some("k-new".into());
        reg.install("m", rotated).unwrap();
        assert_eq!(
            reg.list("m").unwrap()[0].api_key.as_deref(),
            Some("k-new"),
            "rotation must still work"
        );

        let mut cleared = installed("dialectic/borrow", "0.9.0");
        cleared.api_key = Some(String::new());
        reg.install("m", cleared).unwrap();
        assert_eq!(
            reg.list("m").unwrap()[0].api_key,
            None,
            "an explicit empty value is a deliberate clear, not a mistake to be undone"
        );
    }

    #[test]
    fn install_same_id_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        reg.install("mini", installed("dialectic/usd-yield", "1.0.0"))
            .unwrap();
        reg.install("mini", installed("dialectic/usd-yield", "1.4.0"))
            .unwrap();
        let listed = reg.list("mini").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].version, "1.4.0");
    }

    #[test]
    fn remove_returns_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        reg.install("mini", installed("dialectic/usd-yield", "1.0.0"))
            .unwrap();
        let removed = reg.remove("mini", "dialectic/usd-yield").unwrap();
        assert_eq!(removed.version, "1.0.0");
        assert!(reg.list("mini").unwrap().is_empty());
    }

    #[test]
    fn remove_missing_is_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        let err = reg.remove("mini", "dialectic/none").unwrap_err();
        assert!(matches!(err, Error::PackageNotInstalled { .. }));
    }

    #[test]
    fn snapshot_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        reg.install("mini", installed("dialectic/usd-yield", "1.0.0"))
            .unwrap();
        // Fresh handle, same dir — full manifest snapshot intact.
        let reg2 = PackageRegistry::new(dir.path().to_path_buf());
        let listed = reg2.list("mini").unwrap();
        let m = &listed[0].manifest;
        assert_eq!(m.chain_section(8453).unwrap().positions.len(), 2);
        assert!(
            m.subscription.is_some(),
            "subscription block survives the snapshot"
        );
        assert_eq!(listed[0].api_key.as_deref(), Some("k-123"));
    }

    #[test]
    fn every_read_surfaces_corruption_instead_of_serving_stale_success() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        reg.install("mini", installed("dialectic/usd-yield", "1.0.0"))
            .unwrap();
        assert_eq!(reg.list("mini").unwrap()[0].version, "1.0.0");
        // Never hide a failed fresh read behind a previously cached success.
        std::fs::write(reg.path("mini"), b"not-json").unwrap();
        assert!(reg.list("mini").is_err());
    }

    #[test]
    fn independent_clients_preserve_each_others_installs_removals_and_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let a = PackageRegistry::new(dir.path().to_path_buf());
        let b = PackageRegistry::new(dir.path().to_path_buf());
        a.install("mini", installed("dialectic/starter", "1.0.0"))
            .unwrap();
        assert_eq!(a.list("mini").unwrap().len(), 1);
        b.install("mini", installed("dialectic/gas", "1.0.0"))
            .unwrap();
        assert_eq!(a.list("mini").unwrap().len(), 2);
        a.install("mini", installed("dialectic/transfers", "1.0.0"))
            .unwrap();
        let mut rotate = installed("dialectic/gas", "1.0.0");
        rotate.api_key = Some("rotated".into());
        b.install("mini", rotate).unwrap();
        let mut upgrade = installed("dialectic/gas", "2.0.0");
        upgrade.api_key = None;
        a.install("mini", upgrade).unwrap();
        assert_eq!(
            b.list("mini").unwrap()[0].api_key.as_deref(),
            Some("rotated")
        );
        b.remove("mini", "dialectic/starter").unwrap();
        assert_eq!(a.list("mini").unwrap().len(), 2);
    }

    #[test]
    fn concurrent_independent_writers_do_not_lose_successful_updates() {
        let dir = tempfile::tempdir().unwrap();
        let start = std::sync::Arc::new(std::sync::Barrier::new(8));
        let workers: Vec<_> = (0..8)
            .map(|i| {
                let reg = PackageRegistry::new(dir.path().to_path_buf());
                let start = start.clone();
                let pkg = installed(&format!("dialectic/package-{i}"), "1.0.0");
                std::thread::spawn(move || {
                    start.wait();
                    reg.install("mini", pkg).unwrap();
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        assert_eq!(reg.list("mini").unwrap().len(), 8);
    }

    // ── pinned trust of installed records ───────────────────────────────────

    fn pin(addr: &str) -> BTreeMap<String, Address> {
        BTreeMap::from([("dialectic".to_string(), addr.parse().unwrap())])
    }

    fn with_bytes(id: &str) -> InstalledPackage {
        let mut v = demo_manifest(id, None);
        sign_manifest(&mut v, VECTORS_KEY);
        InstalledPackage {
            signed_manifest: Some(serde_json::to_string(&v).unwrap()),
            ..installed(id, "1.0.0")
        }
    }

    #[test]
    fn a_record_with_signed_bytes_reverifies_against_the_pin() {
        let pkg = with_bytes("dialectic/usd-yield");
        assert!(matches!(
            pkg.pinned_trust(&pin(VECTORS_ADDR)),
            InstallTrust::Pinned(m) if m.package_id == "dialectic/usd-yield"
        ));
        // The shipped pin is not the test key: without the explicit config
        // pin the same bytes are not trusted.
        assert!(matches!(
            pkg.pinned_trust(&BTreeMap::new()),
            InstallTrust::Untrusted(_)
        ));
    }

    /// Migration: a registry file written without signed bytes still loads,
    /// and reads as needing a check, never as trusted.
    #[test]
    fn an_earlier_registry_file_loads_and_needs_reverification() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        let legacy = installed("dialectic/usd-yield", "1.0.0");
        let mut file = serde_json::json!({ "packages": [legacy] });
        file["packages"][0]
            .as_object_mut()
            .unwrap()
            .remove("signed_manifest");
        std::fs::create_dir_all(dir.path()).unwrap();
        std::fs::write(reg.path("mini"), file.to_string()).unwrap();
        let listed = reg.list("mini").unwrap();
        assert_eq!(listed.len(), 1);
        assert!(matches!(
            listed[0].pinned_trust(&pin(VECTORS_ADDR)),
            InstallTrust::NeedsReverification
        ));
        let split = PinnedInstalls::of(&listed, &pin(VECTORS_ADDR));
        assert!(split.manifests.is_empty());
        assert_eq!(split.needs_reverification.len(), 1);
        let msg = reverification_message(&["dialectic/usd-yield"]);
        assert!(is_reverification(&msg), "{msg}");
        assert!(msg.contains("no signature from you"), "{msg}");
    }

    #[test]
    fn signed_bytes_survive_a_round_trip_through_the_registry() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        reg.install("mini", with_bytes("dialectic/usd-yield"))
            .unwrap();
        let listed = reg.list("mini").unwrap();
        assert!(matches!(
            listed[0].pinned_trust(&pin(VECTORS_ADDR)),
            InstallTrust::Pinned(_)
        ));
    }

    /// A catalog as `fetch_catalog` hands it over: verified manifests plus
    /// their served bytes and raw content hashes.
    fn catalog_of(values: &[serde_json::Value]) -> crate::packages::catalog::Catalog {
        let mut cat = crate::packages::catalog::Catalog {
            packages: vec![],
            rejected: vec![],
            no_longer_offered: vec![],
            unpinned: vec![],
            content_hashes: Default::default(),
            raw_manifests: Default::default(),
            generated_at: None,
        };
        for v in values {
            let m = verify_manifest(v).unwrap();
            cat.content_hashes.insert(
                m.package_id.clone(),
                crate::packages::raw_manifest_content_hash(v).unwrap(),
            );
            cat.raw_manifests
                .insert(m.package_id.clone(), serde_json::to_string(v).unwrap());
            cat.packages.push(m);
        }
        cat
    }

    fn signed(id: &str, version: &str) -> serde_json::Value {
        let mut v = demo_manifest(id, Some("http://127.0.0.1:1"));
        v["version"] = serde_json::json!(version);
        sign_manifest(&mut v, VECTORS_KEY);
        v
    }

    /// A record written without signed bytes: content hash recorded, no bytes.
    fn legacy_of(v: &serde_json::Value) -> InstalledPackage {
        let m = verify_manifest(v).unwrap();
        InstalledPackage {
            package_id: m.package_id.clone(),
            version: m.version.clone(),
            installed_at_unix: 1,
            api_key: Some("k".into()),
            manifest: m,
            content_hash: crate::packages::raw_manifest_content_hash(v),
            signed_manifest: None,
        }
    }

    #[test]
    fn a_matching_legacy_install_is_verified_from_the_catalog_with_no_reinstall() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        let v = signed("dialectic/usd-yield", "1.0.0");
        reg.install("mini", legacy_of(&v)).unwrap();
        let healed = reg
            .reverify_from_catalog("mini", &catalog_of(&[v]), &pin(VECTORS_ADDR))
            .unwrap();
        assert_eq!(healed, vec!["dialectic/usd-yield".to_string()]);
        let listed = reg.list("mini").unwrap();
        assert!(matches!(
            listed[0].pinned_trust(&pin(VECTORS_ADDR)),
            InstallTrust::Pinned(_)
        ));
        // Nothing else about the record moved.
        assert_eq!(listed[0].version, "1.0.0");
        assert_eq!(listed[0].api_key.as_deref(), Some("k"));
    }

    #[test]
    fn a_version_or_content_mismatch_stays_unverified() {
        let dir = tempfile::tempdir().unwrap();
        let reg = PackageRegistry::new(dir.path().to_path_buf());
        let installed_v = signed("dialectic/usd-yield", "1.0.0");
        reg.install("mini", legacy_of(&installed_v)).unwrap();

        // A newer version in the catalog is never adopted this way.
        let newer = signed("dialectic/usd-yield", "1.1.0");
        // Same version, different signed content.
        let mut edited = demo_manifest("dialectic/usd-yield", Some("http://127.0.0.1:1"));
        edited["metadata"]["name"] = serde_json::json!("Different content");
        sign_manifest(&mut edited, VECTORS_KEY);
        for cat in [catalog_of(&[newer]), catalog_of(&[edited]), catalog_of(&[])] {
            assert!(
                reg.reverify_from_catalog("mini", &cat, &pin(VECTORS_ADDR))
                    .unwrap()
                    .is_empty()
            );
        }
        // The exact bytes, but not from the pinned key: still unverified.
        assert!(
            reg.reverify_from_catalog(
                "mini",
                &catalog_of(std::slice::from_ref(&installed_v)),
                &BTreeMap::new()
            )
            .unwrap()
            .is_empty()
        );
        // No recorded content hash: nothing to compare, so nothing adopted.
        let mut no_hash = legacy_of(&installed_v);
        no_hash.content_hash = None;
        reg.install("mini", no_hash).unwrap();
        assert!(
            reg.reverify_from_catalog("mini", &catalog_of(&[installed_v]), &pin(VECTORS_ADDR))
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            reg.list("mini").unwrap()[0].pinned_trust(&pin(VECTORS_ADDR)),
            InstallTrust::NeedsReverification
        ));
    }
}
