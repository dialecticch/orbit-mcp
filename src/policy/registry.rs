//! Per-machine mandate registry with hot-reload.
//!
//! File edits on disk are human by definition: a changed mtime triggers
//! re-parse + validation + a VERSION-MUST-INCREASE check. Any failure keeps
//! the previously loaded mandate and logs a warning — a bad edit can never
//! strip protections by knocking the mandate out entirely, and a same-version
//! rewrite can never silently swap semantics.

use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::SystemTime};

use crate::{
    error::{Error, Result},
    policy::global::{GlobalMandate, parse_global, validate_global},
    policy::mandate::{Mandate, default_mandate_path_in, parse_mandate, validate_mandate},
    settings::Settings,
};

struct Loaded {
    mandate: Mandate,
    mtime: SystemTime,
}

struct Slot {
    path: PathBuf,
    loaded: Option<Loaded>,
}

struct LoadedGlobal {
    mandate: GlobalMandate,
    mtime: SystemTime,
}

/// The G1 document lives beside the per-safe ones as one file, so the fleet's
/// schema flips in one write and rolls back in one removal.
pub fn default_global_mandate_path() -> PathBuf {
    default_global_mandate_path_in(&crate::settings::state_dir())
}

/// The G1 document under an explicit state dir, for callers with a state
/// directory of their own.
pub fn default_global_mandate_path_in(state_dir: &std::path::Path) -> PathBuf {
    state_dir.join("mandates").join("global.toml")
}

/// The registry's durable memory of the highest G1 version that has ever
/// governed this fleet.
///
/// It lives beside the document because it must outlive it: rollback removes
/// `global.toml`. Named on its own stem so `perms::write_private`'s `.tmp`
/// sibling cannot collide with the mandate document's.
fn floor_path_for(global_path: &std::path::Path) -> PathBuf {
    global_path.with_file_name("global-floor.toml")
}

#[derive(serde::Deserialize)]
struct RecordedFloor {
    version: u64,
}

/// The version the next activation must strictly exceed: the loaded mandate's
/// version, else the version of the mandate file on disk. A file on disk that
/// is not active still bumps this floor.
///
/// `Ok(None)` means no floor (nothing loaded and no file). `Err` means a file
/// is there and its version could not be read; `activate`'s guard is
/// `if let Some(cv)`, so `None` would skip it.
fn slot_current_version(slot: &Slot) -> Result<Option<u64>> {
    if let Some(l) = slot.loaded.as_ref() {
        return Ok(Some(l.mandate.mandate.version));
    }
    let raw = match std::fs::read_to_string(&slot.path) {
        Ok(raw) => raw,
        // No file (or unreadable) — no floor to exceed. First activation.
        Err(_) => return Ok(None),
    };
    let cur = parse_mandate(&raw).map_err(|e| {
        Error::Config(format!(
            "the mandate already at {} cannot be read, so the version it reached is unknown and \
             a superseded proposal cannot be told from a fresh one: {e}",
            slot.path.display()
        ))
    })?;
    Ok(Some(cur.mandate.version))
}

/// A mandate document that is on disk and does not load.
///
/// Distinct from "no mandate": an absent mandate is written, a refused one is
/// fixed.
#[derive(Debug, Clone, PartialEq)]
pub struct RefusedDocument {
    /// The file to edit.
    pub path: PathBuf,
    /// `"g1"` or `"per_chain"` — which loader refused it, so the remedy is
    /// read against the right schema.
    pub schema: &'static str,
    /// The loader's own words, not re-phrased.
    pub why: String,
}

impl RefusedDocument {
    /// The one sentence every surface says about this, so two surfaces cannot
    /// describe the same file differently.
    pub fn note(&self) -> String {
        format!(
            "a mandate document is already at {} and it is REFUSED, so nothing governs this safe \
             — this is not a missing mandate, it is a broken one, and writing a new one will \
             leave this file in place. Fix it: {}",
            self.path.display(),
            self.why
        )
    }
}

/// Per configured Safe (sorted by name): whether its config has a rootfile.
fn coverage_inputs_of(settings: &Settings) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = settings
        .machines
        .iter()
        .map(|(name, cfg)| (name.clone(), cfg.rootfile.is_some()))
        .collect();
    v.sort();
    v
}

/// The G1 document as every consumer reads it. Each `mandate.safes` entry that
/// is not already a configured key and matches exactly one configured key under
/// the shared Safe-matching rule (`onboard::add_chain::same_safe`) is replaced
/// by that key, and so is the signed overlay scope's entry. An entry matching no
/// key, or several, is left as written and the aggregates fail closed on it.
/// Only the in-memory view changes; the file keeps the signed bytes.
///
/// Later comparisons are exact on configured keys (`g1_runtime::names_safe`);
/// keys that collide under `same_safe` are ambiguous, so the fleet resolves
/// Mixed and activation refuses.
///
/// Predicted entries are resolved first by identity
/// (`overlay_scope::resolve_predicted`): one configured at its exact (chain id,
/// address) reads as that key; one not created yet is set aside and governs
/// nothing.
///
/// Every entry point that establishes the active view calls this: Service boot,
/// one-shot CLI loads, the reload (`apply_refresh`) and the activation commit.
/// Each Safe signed before it existed that `settings` configure at exactly its
/// signed (chain id, address) is recorded as seen. Never called from the view
/// builder, which stays a pure read.
pub fn record_landed_at(
    global_path: &std::path::Path,
    state: &std::path::Path,
    settings: &Settings,
) {
    let Ok(raw) = std::fs::read_to_string(global_path) else {
        return;
    };
    let Ok(doc) = parse_global(&raw) else {
        return;
    };
    crate::policy::overlay_scope::record_landed(
        state,
        &doc,
        &crate::policy::overlay_scope::configured_identities(settings),
    );
}

pub(crate) fn canonical_view_in(m: &GlobalMandate, settings: &Settings) -> GlobalMandate {
    let mut names: Vec<String> = settings.machines.keys().cloned().collect();
    names.sort();
    canonical_view_of(
        m,
        &names,
        &crate::policy::overlay_scope::configured_identities(settings),
        &settings.state_dir(),
    )
}

fn canonical_view_of(
    m: &GlobalMandate,
    configured: &[String],
    identities: &[crate::policy::overlay_scope::ConfiguredIdentity],
    state: &std::path::Path,
) -> GlobalMandate {
    let mut out = m.clone();
    crate::policy::overlay_scope::resolve_predicted(&mut out, identities, state);
    for entry in out.mandate.safes.iter_mut() {
        if configured.iter().any(|k| k == entry) {
            continue;
        }
        let matches: Vec<&String> = configured
            .iter()
            .filter(|k| crate::onboard::add_chain::same_safe(entry, k))
            .collect();
        if let [key] = matches.as_slice() {
            let written = std::mem::replace(entry, (*key).clone());
            if let Some(scope) = out.overlay_scope.as_mut()
                && let Some(binding) = scope.safes.remove(&written)
            {
                scope.safes.insert((*key).clone(), binding);
            }
        }
    }
    out
}

pub struct MandateRegistry {
    slots: Mutex<HashMap<String, Slot>>,
    /// The single G1 document, when one exists. `None` ⇒ the whole fleet is
    /// on the per-chain schema.
    global: Mutex<Option<LoadedGlobal>>,
    global_path: PathBuf,
    /// Durable across the rollback that removes `global_path` — see
    /// `floor_path_for`.
    global_floor_path: PathBuf,
    /// Every safe Orbit has configured. Proposals, the coverage-revision
    /// draft, approval equality and ACTIVATION (`coverage_gap`) read this.
    configured: Vec<String>,
    /// The coverage denominator `schema_state` reads: per Safe, whether its
    /// config carries a rootfile. Refreshed at the reload point
    /// (`refresh_coverage`); the setup record is read live in `coverage`.
    coverage_inputs: Mutex<Vec<(String, bool)>>,
    /// Where each Safe's setup record lives.
    state_dir: PathBuf,
    /// Each configured Safe's (chain id, address), so a predicted entry is
    /// matched by identity. Fixed with `configured`: the registry is rebuilt
    /// when the set of Safes changes (`tools::refresh_state`).
    identities: Vec<crate::policy::overlay_scope::ConfiguredIdentity>,
    /// Configured names with no Safe address yet (setup's placeholder), the only
    /// entries a predicted document may leave out.
    placeholders: Vec<String>,
}

impl MandateRegistry {
    pub fn new(settings: &Settings) -> Self {
        let mut slots = HashMap::new();
        for (name, cfg) in &settings.machines {
            let path = cfg
                .mandate_path
                .clone()
                .unwrap_or_else(|| default_mandate_path_in(&settings.state_dir(), name));
            slots.insert(name.clone(), Slot { path, loaded: None });
        }
        let mut configured: Vec<String> = settings.machines.keys().cloned().collect();
        configured.sort();
        let coverage_inputs = Mutex::new(coverage_inputs_of(settings));
        // Through the SETTINGS, not the free function: a Service built
        // against its own state dir must not read the operator's real one.
        let global_path = default_global_mandate_path_in(&settings.state_dir());
        Self {
            slots: Mutex::new(slots),
            global: Mutex::new(None),
            global_floor_path: floor_path_for(&global_path),
            global_path,
            configured,
            coverage_inputs,
            state_dir: settings.state_dir(),
            identities: crate::policy::overlay_scope::configured_identities(settings),
            placeholders: settings
                .machines
                .iter()
                .filter(|(_, c)| c.safe.is_zero())
                .map(|(n, _)| n.clone())
                .collect(),
        }
    }

    /// Test-only accessors for the resolved G1 path and the version it currently
    /// reports, so a test can assert where the registry looks.
    #[cfg(test)]
    pub fn global_path_for_test(&self) -> PathBuf {
        self.global_path.clone()
    }

    #[cfg(test)]
    pub fn global_version_for_test(&self) -> Option<u64> {
        self.global.lock().ok().and_then(|g| {
            g.as_ref()
                .map(|_| 0u64)
                .or_else(|| self.global_path.exists().then_some(0))
        })
    }

    /// Test-only: the same registry with the G1 slot pointed at a temp file; the
    /// activation/rollback cycle is a file lifecycle, and
    /// `default_global_mandate_path()` is the real state directory.
    #[cfg(test)]
    pub fn with_global_path(settings: &Settings, global_path: PathBuf) -> Self {
        Self {
            global_floor_path: floor_path_for(&global_path),
            global_path,
            ..Self::new(settings)
        }
    }

    pub fn configured_safes(&self) -> &[String] {
        &self.configured
    }

    /// The configured Safes a signed G1 document must cover for the fleet to be
    /// on one schema. A Safe leaves only when it is provably not set up
    /// (`root_update::counts_toward_coverage`: no rootfile, no setup record).
    /// Only `schema_state` uses this; activation stays on `configured`.
    pub fn coverage(&self) -> Vec<String> {
        self.coverage_inputs
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, rootfile_set)| {
                crate::onboard::root_update::counts_toward_coverage(
                    *rootfile_set,
                    crate::onboard::root_update::setup_record_absent(&self.state_dir, name),
                    // No library without a rootfile (tools::Service::new).
                    *rootfile_set,
                )
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Re-read which configured Safes carry a rootfile, at the reload point
    /// (`refresh_state`), so a rootfile linked at runtime counts without a
    /// restart.
    pub fn refresh_coverage(&self, settings: &Settings) {
        *self.coverage_inputs.lock().unwrap() = coverage_inputs_of(settings);
    }

    pub fn global_mandate_path(&self) -> &std::path::Path {
        &self.global_path
    }

    /// Where config gains a Safe (`tools::apply_refresh`), the active limits'
    /// Safes signed before they existed that are configured now at exactly their
    /// signed identity are recorded as seen (`overlay_scope::record_landed`).
    /// The only writer besides the activation commit.
    pub fn record_landed_predicted(&self, settings: &Settings) {
        record_landed_at(&self.global_path, &self.state_dir, settings);
    }

    /// Every file whose presence says a mandate governs or governed:
    /// the G1 document, its version floor, and each safe's per-chain document.
    pub fn governance_paths(&self) -> (PathBuf, PathBuf, Vec<(String, PathBuf)>) {
        let slots = self
            .slots
            .lock()
            .unwrap()
            .iter()
            .map(|(name, s)| (name.clone(), s.path.clone()))
            .collect();
        (
            self.global_path.clone(),
            floor_path_for(&self.global_path),
            slots,
        )
    }

    /// The active G1 document, hot-reloaded on mtime change with the same
    /// discipline as `active()`: re-parse, re-validate, and refuse a change that
    /// does not bump `version`. A bad edit keeps the previous document.
    pub fn active_global(&self) -> Option<GlobalMandate> {
        let mut g = self.global.lock().unwrap();
        let meta = match std::fs::metadata(&self.global_path) {
            Ok(m) => m,
            // No file: the fleet is per-chain. A file that DISAPPEARS is a
            // deliberate rollback, so the loaded document is dropped too.
            Err(_) => {
                *g = None;
                return None;
            }
        };
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let needs_load = match &*g {
            None => true,
            Some(l) => l.mtime != mtime,
        };
        if needs_load {
            match std::fs::read_to_string(&self.global_path)
                .map_err(|e| Error::Config(format!("global mandate read: {e}")))
                .and_then(|raw| parse_global(&raw))
                .and_then(|m| validate_global(&m).map(|_| m))
            {
                Ok(m) => {
                    let version_ok = g
                        .as_ref()
                        .map(|l| m.mandate.version > l.mandate.mandate.version)
                        .unwrap_or(true);
                    if version_ok {
                        tracing::info!(version = m.mandate.version, "G1 mandate (re)loaded");
                        crate::policy::ever_governed::record_beside(&self.global_path);
                        *g = Some(LoadedGlobal {
                            mandate: canonical_view_of(
                                &m,
                                &self.configured,
                                &self.identities,
                                &self.state_dir,
                            ),
                            mtime,
                        });
                    } else {
                        tracing::warn!(
                            "G1 mandate file changed WITHOUT a version bump — keeping the previous document (bump [mandate].version to apply)"
                        );
                        if let Some(l) = g.as_mut() {
                            l.mtime = mtime;
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "G1 mandate file invalid — keeping the previous document");
                    if let Some(l) = g.as_mut() {
                        l.mtime = mtime;
                    }
                }
            }
        }
        g.as_ref().map(|l| l.mandate.clone())
    }

    /// Which schema the configured fleet is on right now.
    pub fn schema_state(&self) -> crate::policy::g1_runtime::SchemaState {
        crate::policy::g1_runtime::SchemaState::resolve(
            &self.coverage(),
            self.active_global().as_ref(),
        )
    }

    /// Approval path for a G1 document. Refuses a stale version and a
    /// document that would leave part of the fleet behind.
    pub fn activate_global(&self, m: &GlobalMandate) -> Result<()> {
        // Validate the document itself: an invalid document never reaches disk.
        validate_global(m)?;
        // Coverage and every consumer read the canonical view (configured keys);
        // the file keeps the signed bytes.
        let view = canonical_view_of(m, &self.configured, &self.identities, &self.state_dir);
        // A setup placeholder (a config entry with no Safe address yet) holds
        // nothing to govern; a document naming a Safe not created yet must not
        // be refused for leaving it out. Every Safe with an address must still
        // be named. Only zero-address placeholders leave the set; a Safe whose
        // chain doesn't resolve stays, so the gap refuses rather than omitting it.
        let with_address: Vec<String> = if view
            .overlay_scope
            .as_ref()
            .is_some_and(|s| s.all_bindings().any(|(_, b)| b.predicted))
        {
            self.configured
                .iter()
                .filter(|n| !self.placeholders.contains(n))
                .cloned()
                .collect()
        } else {
            self.configured.clone()
        };
        if let Some(gap) = crate::policy::g1_runtime::coverage_gap(&with_address, &view) {
            return Err(Error::Config(gap));
        }
        // ... and an entry that names nothing configured is refused: every
        // consumer looks Safes up by configured key, so it would govern
        // nothing it can read.
        let unknown: Vec<&String> = view
            .mandate
            .safes
            .iter()
            .filter(|s| !self.configured.iter().any(|k| k == *s))
            .collect();
        if !unknown.is_empty() {
            return Err(Error::Config(format!(
                "refusing to activate: this G1 mandate names {unknown:?}, which Orbit does not \
                 have configured. Remove them from `mandate.safes` (or configure them) and re-sign."
            )));
        }
        // The SAME floor `propose_global_mandate` numbers against.
        // Computed before the lock, because it consults the loaded document.
        let floor = self.global_version_floor();
        let mut g = self.global.lock().unwrap();
        if let Some(cv) = floor
            && m.mandate.version <= cv
        {
            return Err(Error::Config(format!(
                "stale activation refused: G1 proposal is version {} but version {} has already governed this fleet — this proposal was superseded; propose a fresh revision and sign that. A version is never re-used, including after a rollback: it must name exactly one document, or an evaluation record cannot say which caps it ran under",
                m.mandate.version, cv
            )));
        }
        if let Some(parent) = self.global_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Config(format!("mandate dir: {e}")))?;
        }
        let toml_s = toml::to_string_pretty(m)
            .map_err(|e| Error::Config(format!("global mandate serialize: {e}")))?;
        // The document lands before the ever-governed marker and the floor
        // below. A stop between the two, followed by the document being deleted
        // or the previous bytes put back before the next boot, is read by the
        // startup floor reconciliation (`proposal_records::floor_bodies`) as
        // never written. The marker is not written first: a failed write would
        // leave a marker for limits that never governed.
        crate::perms::write_private(&self.global_path, toml_s.as_bytes())
            .map_err(|e| Error::Config(format!("global mandate write: {e}")))?;
        let mtime = std::fs::metadata(&self.global_path)
            .and_then(|md| md.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        *g = Some(LoadedGlobal {
            mandate: view,
            mtime,
        });
        crate::policy::ever_governed::record_beside(&self.global_path);
        // The activation commit records which Safes signed before they existed
        // are configured now (never the read path).
        crate::policy::overlay_scope::record_landed(&self.state_dir, m, &self.identities);
        tracing::info!(
            version = m.mandate.version,
            safes = ?m.mandate.safes,
            "G1 GLOBAL mandate ACTIVATED — the whole fleet switched schema in one write"
        );
        // The record is a separate file and its writer takes no lock, so the
        // guard is dropped first.
        drop(g);
        self.note_global_version(m.mandate.version);
        Ok(())
    }

    /// Roll the fleet back to the per-chain schema, in one removal.
    ///
    /// Per-safe mandate files are never deleted (G1 only stops them being
    /// consulted), so each safe returns to the mandate it already had.
    ///
    /// Returns the removed document. `Err` when no G1 document is active.
    ///
    /// Reachable only from the owner endpoint behind a Safe-owner signature:
    /// rollback removes every global-NAV cap at once, which the agent must never
    /// do to itself.
    pub fn deactivate_global(&self) -> Result<GlobalMandate> {
        let mut g = self.global.lock().unwrap();
        let removed = g
            .as_ref()
            .map(|l| l.mandate.clone())
            .or_else(|| {
                std::fs::read_to_string(&self.global_path)
                    .ok()
                    .and_then(|raw| parse_global(&raw).ok())
            })
            .ok_or_else(|| {
                Error::Config(
                    "no G1 mandate is active, so there is nothing to roll back — the fleet is \
                     already on the per-chain schema"
                        .into(),
                )
            })?;
        match std::fs::remove_file(&self.global_path) {
            Ok(()) => {}
            // Already gone (a hand-removal, a racing rollback): not a failure;
            // the in-memory slot is still cleared below.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::Config(format!(
                    "global mandate removal failed, so the fleet is STILL on G1: {e}"
                )));
            }
        }
        *g = None;
        tracing::info!(
            version = removed.mandate.version,
            safes = ?removed.mandate.safes,
            "G1 GLOBAL mandate DEACTIVATED — the whole fleet returned to the per-chain schema in one removal"
        );
        // The last moment this version is knowable from the document itself.
        // Activation already recorded it, so this is normally a no-op, but a
        // hand-placed `global.toml` never went through `activate_global`. The
        // guard goes first, as in `activate_global`.
        drop(g);
        self.note_global_version(removed.mandate.version);
        Ok(removed)
    }

    /// The G1 version floor: the highest version that has ever governed this
    /// fleet. `None` only when none ever has.
    ///
    /// `propose_global_mandate` numbers above it and `activate_global` refuses
    /// at or below it. Its sources survive deactivation:
    ///
    /// - the active document, loaded or on disk (present only while G1 governs);
    /// - the recorded floor beside it, which rollback does not remove.
    ///
    /// The startup reconciliation (`reconcile_global_floor`) raises the recorded
    /// floor from the proposal history.
    pub fn global_version_floor(&self) -> Option<u64> {
        let active = self
            .global
            .lock()
            .unwrap()
            .as_ref()
            .map(|l| l.mandate.mandate.version)
            .or_else(|| {
                std::fs::read_to_string(&self.global_path)
                    .ok()
                    .and_then(|raw| parse_global(&raw).ok())
                    .map(|d| d.mandate.version)
            });
        // The durable half: a rolled-back document is gone from both sources
        // above.
        active.into_iter().chain(self.recorded_floor()).max()
    }

    /// The durable record alone, not the composite floor. `note_global_version`
    /// compares against this: while a document is active the composite floor
    /// already reports that version, so an activation would write nothing.
    fn recorded_floor(&self) -> Option<u64> {
        std::fs::read_to_string(&self.global_floor_path)
            .ok()
            .and_then(|raw| toml::from_str::<RecordedFloor>(&raw).ok())
            .map(|f| f.version)
    }

    /// Raise the durable floor to `version`. Never lowers it.
    ///
    /// A write failure is logged, not returned: the callers (activation and
    /// rollback) have already succeeded, and the startup reconciliation
    /// re-raises the floor on the next boot.
    pub fn note_global_version(&self, version: u64) {
        if self.recorded_floor().is_some_and(|f| f >= version) {
            return;
        }
        let body = format!(
            "# The highest G1 version that has ever governed this fleet.\n\
             #\n\
             # Written by Orbit on activation and on rollback, and read when a\n\
             # new G1 proposal is numbered. It deliberately OUTLIVES global.toml:\n\
             # a rollback removes the document, and re-using its version number\n\
             # would make one version name two different documents.\n\
             #\n\
             # Lowering or deleting this file lets an already-used version be\n\
             # issued again. Nothing stops whoever controls the state directory\n\
             # from doing that; this note is so it is never done by accident.\n\
             version = {version}\n"
        );
        match crate::perms::write_private(&self.global_floor_path, body.as_bytes()) {
            Ok(()) => tracing::info!(version, "G1 version floor raised"),
            Err(e) => tracing::warn!(
                error = %e,
                version,
                "could not record the G1 version floor — a proposal made before the next restart \
                 may re-use a version that has already governed this fleet"
            ),
        }
    }

    /// The floor a fresh G1 proposal must exceed: the global floor and the
    /// per-chain versions the fleet is coming from.
    ///
    /// The per-chain half is numbering-only and not part of
    /// `global_version_floor`: per-chain files are dormant under G1, and folding
    /// them into the activation check would let a bump to a dormant file refuse
    /// the next G1 revision.
    pub fn global_proposal_floor(&self, safes: &[String]) -> u64 {
        safes
            .iter()
            .filter_map(|s| self.current_version_per_chain(s))
            .chain(self.global_version_floor())
            .max()
            .unwrap_or(0)
    }

    /// Raise the recorded floor from the proposals that were activated.
    ///
    /// Run at every boot (idempotent), so a failed floor write heals on the next
    /// start and a host whose build recorded no floor is covered. Bodies that no
    /// longer parse are skipped.
    pub fn reconcile_global_floor(&self, activated_bodies: &[String]) {
        let highest = activated_bodies
            .iter()
            .filter_map(|raw| parse_global(raw).ok())
            .map(|d| d.mandate.version)
            .max();
        if let Some(v) = highest {
            self.note_global_version(v);
        }
    }

    pub fn mandate_path(&self, machine: &str) -> Option<PathBuf> {
        self.slots
            .lock()
            .unwrap()
            .get(machine)
            .map(|s| s.path.clone())
    }

    /// The version floor a fresh proposal must exceed to activate (loaded
    /// version, else the on-disk file's). `None` when nothing is loaded and no
    /// file exists yet.
    /// Per-chain slot only: under G1 this is `None` while a signed global
    /// document decides every action, so never use it to decide whether a
    /// machine is governed (use `pipeline::governing_mandate*`).
    /// For reporting and proposal numbering only: an unreadable file collapses
    /// to `None` here. The activation path must not collapse it; see `activate`.
    pub fn current_version_per_chain(&self, machine: &str) -> Option<u64> {
        self.slots
            .lock()
            .unwrap()
            .get(machine)
            .and_then(|s| slot_current_version(s).ok().flatten())
    }

    /// A mandate document exists for this safe and cannot be loaded: the reason,
    /// and the path to the file to edit.
    ///
    /// `None` means no document, or a document that loads; ask
    /// `governing_mandate` which.
    ///
    /// A fresh read rather than a remembered error, since a cached reason
    /// outlives the file it describes.
    pub fn refused_document_for(
        &self,
        machine: &str,
        operating_mode: &str,
    ) -> Option<RefusedDocument> {
        // Not `path.exists()`: it answers false when the file cannot be stat'd
        // (directory permission, dead mount). Only `NotFound` reads as "no
        // document"; every other io error is reported as an unreadable document.
        let read = |path: &std::path::Path| -> Option<Result<String>> {
            match std::fs::read_to_string(path) {
                Ok(raw) => Some(Ok(raw)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => Some(Err(Error::Config(format!(
                    "{} exists but could not be read, so whether it governs is unknown: {e}",
                    path.display()
                )))),
            }
        };

        // The G1 document first: when one exists it governs and a per-chain file
        // is dormant beside it, so a refused G1 document is the whole answer.
        if let Some(raw) = read(&self.global_path) {
            return match raw
                .and_then(|raw| parse_global(&raw))
                .and_then(|m| validate_global(&m).map(|_| ()))
            {
                Ok(()) => None,
                Err(e) => Some(RefusedDocument {
                    path: self.global_path.clone(),
                    schema: "g1",
                    why: e.to_string(),
                }),
            };
        }

        let path = self.slots.lock().unwrap().get(machine)?.path.clone();
        let raw = read(&path)?;
        match raw
            .and_then(|raw| parse_mandate(&raw))
            .and_then(|m| validate_mandate(&m, operating_mode).map(|_| ()))
        {
            Ok(()) => None,
            Err(e) => Some(RefusedDocument {
                path,
                schema: "per_chain",
                why: e.to_string(),
            }),
        }
    }

    /// The active per-chain mandate, hot-reloading if the file changed.
    /// `None` when no valid per-chain mandate has ever loaded: no writes under
    /// the per-chain schema, and nothing at all under G1 (the global document
    /// governs and this slot is dormant).
    /// Authorization goes through `pipeline::governing_mandate*`.
    pub fn active_per_chain(&self, machine: &str, operating_mode: &str) -> Option<Mandate> {
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.get_mut(machine)?;

        let meta = match std::fs::metadata(&slot.path) {
            Ok(m) => m,
            Err(_) => return slot.loaded.as_ref().map(|l| l.mandate.clone()),
        };
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let needs_load = match &slot.loaded {
            None => true,
            Some(l) => l.mtime != mtime,
        };
        if needs_load {
            match std::fs::read_to_string(&slot.path)
                .map_err(|e| Error::Config(format!("mandate read {}: {}", slot.path.display(), e)))
                .and_then(|raw| parse_mandate(&raw))
                .and_then(|m| validate_mandate(&m, operating_mode).map(|_| m))
            {
                Ok(m) => {
                    let version_ok = slot
                        .loaded
                        .as_ref()
                        .map(|l| m.mandate.version > l.mandate.mandate.version)
                        .unwrap_or(true);
                    if version_ok {
                        tracing::info!(machine, version = m.mandate.version, "mandate (re)loaded");
                        crate::policy::ever_governed::record_beside(&slot.path);
                        slot.loaded = Some(Loaded { mandate: m, mtime });
                    } else {
                        tracing::warn!(
                            machine,
                            "mandate file changed WITHOUT a version bump — keeping the previous mandate (bump [mandate].version to apply)"
                        );
                        // Remember the mtime so we don't re-warn every call.
                        if let Some(l) = slot.loaded.as_mut() {
                            l.mtime = mtime;
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(machine, error = %e, "mandate file invalid — keeping the previous mandate");
                    if let Some(l) = slot.loaded.as_mut() {
                        l.mtime = mtime;
                    }
                }
            }
        }
        slot.loaded.as_ref().map(|l| l.mandate.clone())
    }

    /// Approval path: atomically write the mandate file and force a reload. The
    /// caller has already validated and version-bumped.
    ///
    /// Stale-activation guard: the signature binds the mandate bytes, not "this
    /// is still the latest", so the incoming version must be strictly greater
    /// than whatever is currently active (loaded, or on disk after a restart).
    pub fn activate(&self, machine: &str, m: &Mandate) -> Result<()> {
        let mut slots = self.slots.lock().unwrap();
        let slot = slots
            .get_mut(machine)
            .ok_or_else(|| Error::UnknownMachine(machine.to_string()))?;
        // `?`, not `.ok()`: a floor that cannot be established is a refusal to
        // activate, never a licence to skip the comparison.
        let current_version = slot_current_version(slot)?;
        if let Some(cv) = current_version
            && m.mandate.version <= cv
        {
            return Err(Error::Config(format!(
                "stale activation refused: proposal is version {} but the active mandate is already version {} — this proposal was superseded; propose a fresh revision and sign that",
                m.mandate.version, cv
            )));
        }
        if let Some(parent) = slot.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Config(format!("mandate dir: {}", e)))?;
        }
        let toml_s = toml::to_string_pretty(m)
            .map_err(|e| Error::Config(format!("mandate serialize: {}", e)))?;
        // The mandate bounds what the operator key may do and sits in the same
        // state dir; same restrictive write.
        crate::perms::write_private(&slot.path, toml_s.as_bytes())
            .map_err(|e| Error::Config(format!("mandate write: {}", e)))?;
        let mtime = std::fs::metadata(&slot.path)
            .and_then(|md| md.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        slot.loaded = Some(Loaded {
            mandate: m.clone(),
            mtime,
        });
        crate::policy::ever_governed::record_beside(&slot.path);
        tracing::info!(
            machine,
            version = m.mandate.version,
            "mandate ACTIVATED via owner approval"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::mandate::parse_mandate;

    fn spec_example(version: u64) -> String {
        format!(
            r#"
[mandate]
version = {version}
machine = "demo"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12

[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#
        )
    }

    fn registry_for(dir: &std::path::Path) -> MandateRegistry {
        let toml = format!(
            r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"
mandate_path = "{}"
"#,
            dir.join("demo.toml").display()
        );
        let settings: Settings = toml::from_str(&toml).unwrap();
        MandateRegistry::new(&settings)
    }

    /// A G1 registry over the SAME single-safe fleet, with both the document
    /// and its floor inside the temp directory.
    fn g1_registry_for(dir: &std::path::Path) -> MandateRegistry {
        let toml = format!(
            r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"
mandate_path = "{}"
"#,
            dir.join("demo.toml").display()
        );
        let settings: Settings = toml::from_str(&toml).unwrap();
        MandateRegistry::with_global_path(&settings, dir.join("mandates").join("global.toml"))
    }

    fn g1_doc(version: u64) -> GlobalMandate {
        parse_global(&format!(
            "[mandate]\nschema = \"g1\"\nversion = {version}\nsafes = [\"demo\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
        ))
        .unwrap()
    }

    /// An invalid G1 document is refused at activation: `activate_global` runs
    /// `validate_global` before it writes anything.
    #[test]
    fn an_invalid_g1_is_refused_at_activation() {
        let dir = tempfile::tempdir().unwrap();
        let reg = g1_registry_for(dir.path());

        // A breaker with max_bleeding_actions = 0 trips on zero observations and
        // denies every increase fleet-wide — the canonical invalid document.
        let bad = parse_global(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n\
             [global.circuit_breaker]\nmax_bleeding_actions = 0\n",
        )
        .expect("parses (syntactically valid, just unenforceable)");

        let err = reg
            .activate_global(&bad)
            .expect_err("an invalid document must be refused at activation")
            .to_string();
        assert!(err.contains("max_bleeding_actions"), "{err}");

        // Nothing was written: the fleet is still per-chain, not governed by a
        // document that would deny every increase.
        assert!(!dir.path().join("mandates").join("global.toml").exists());
        assert_eq!(reg.global_version_floor(), None);

        // A valid document still activates.
        reg.activate_global(&g1_doc(1))
            .expect("a valid document activates");
    }

    /// The floor outlives the document, because rollback removes the
    /// document by design.
    #[test]
    fn the_global_floor_survives_the_rollback_that_removes_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let reg = g1_registry_for(dir.path());

        assert_eq!(reg.global_version_floor(), None, "nothing has governed yet");
        reg.activate_global(&g1_doc(4)).expect("activates");
        assert_eq!(reg.global_version_floor(), Some(4));
        // Recorded when it starts governing, not when it stops, so it survives
        // any way a document can go away (including `rm`).
        assert_eq!(
            reg.recorded_floor(),
            Some(4),
            "the durable record was not written at activation"
        );

        reg.deactivate_global().expect("rolls back");
        assert!(!dir.path().join("mandates").join("global.toml").exists());
        assert_eq!(
            reg.global_version_floor(),
            Some(4),
            "the document is gone; what it VERSIONED is not"
        );

        // Both sides of the one floor: the number cannot be re-used, and the
        // next one up is accepted.
        assert!(reg.activate_global(&g1_doc(4)).is_err());
        assert!(reg.activate_global(&g1_doc(3)).is_err());
        reg.activate_global(&g1_doc(5)).expect("above the floor");
        assert_eq!(reg.global_version_floor(), Some(5));
    }

    /// A floor that can go down is not a floor. It also has to survive the
    /// process that wrote it — a restart re-reads it from disk, which is the
    /// only reason it is a file at all.
    #[test]
    fn the_recorded_floor_never_lowers_and_outlives_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let reg = g1_registry_for(dir.path());
        reg.activate_global(&g1_doc(7)).expect("activates");
        reg.deactivate_global().expect("rolls back");

        reg.note_global_version(2);
        assert_eq!(reg.global_version_floor(), Some(7), "a floor never lowers");

        // A fresh registry over the same state directory — the restart.
        let restarted = g1_registry_for(dir.path());
        assert_eq!(
            restarted.global_version_floor(),
            Some(7),
            "the floor did not survive a restart, so the first proposal after one re-uses v7"
        );
    }

    /// The recovery path for a host that activated and rolled back before the
    /// floor was recorded anywhere.
    #[test]
    fn the_floor_is_reconciled_from_the_proposals_that_were_activated() {
        let dir = tempfile::tempdir().unwrap();
        let reg = g1_registry_for(dir.path());

        // No document, no record: a re-proposal here would re-issue v4.
        assert_eq!(reg.global_version_floor(), None);

        let history = vec![
            toml::to_string_pretty(&g1_doc(4)).unwrap(),
            toml::to_string_pretty(&g1_doc(2)).unwrap(),
            // A body from an older schema is skipped, not fatal.
            "[mandate]\nversion = 99\nmachine = \"demo\"\n".to_string(),
        ];
        reg.reconcile_global_floor(&history);
        assert_eq!(
            reg.global_version_floor(),
            Some(4),
            "the HIGHEST activated proposal, and only ones that parse as G1"
        );

        // Idempotent: it runs every boot.
        reg.reconcile_global_floor(&history);
        assert_eq!(reg.global_version_floor(), Some(4));
        assert!(reg.activate_global(&g1_doc(4)).is_err());
        reg.activate_global(&g1_doc(5)).expect("above the floor");
    }

    /// A hand-placed document never went through `activate_global`, so the
    /// rollback that removes it is the last moment its version is knowable.
    #[test]
    fn rolling_back_a_hand_placed_document_still_records_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let reg = g1_registry_for(dir.path());
        let path = dir.path().join("mandates").join("global.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, toml::to_string_pretty(&g1_doc(6)).unwrap()).unwrap();

        assert_eq!(reg.global_version_floor(), Some(6), "read from the file");
        reg.deactivate_global().expect("rolls back");
        assert_eq!(
            reg.global_version_floor(),
            Some(6),
            "placed by hand, rolled back through the route — the number is still spent"
        );
    }

    // mtime granularity on some filesystems is 1s — force distinct mtimes.
    fn write_with_new_mtime(path: &std::path::Path, content: &str) {
        std::fs::write(path, content).unwrap();
        let t = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
        let ft = filetime::FileTime::from_system_time(t);
        filetime::set_file_mtime(path, ft).unwrap();
    }

    #[test]
    fn no_file_means_no_mandate() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry_for(dir.path());
        assert!(reg.active_per_chain("demo", "OPEN").is_none());
    }

    /// A mandate file on disk sets the activation floor even when it was never
    /// loaded as active: `propose_mandate` reads `current_version()` and numbers
    /// above it, so it never emits a proposal at or below the on-disk file.
    #[test]
    fn on_disk_file_sets_the_activation_floor_even_when_inactive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.toml");
        let reg = registry_for(dir.path());

        // Empty: no floor.
        assert_eq!(reg.current_version_per_chain("demo"), None);

        // A file on disk, never loaded (no active()/activate() call), still
        // sets the floor to its version — the value activate() guards against.
        std::fs::write(&path, spec_example(3)).unwrap();
        assert_eq!(reg.current_version_per_chain("demo"), Some(3));

        // The old deadlock: propose emits v1 while this file sits at v3, and
        // activate refuses forever.
        let v1 = parse_mandate(&spec_example(1)).unwrap();
        assert!(
            reg.activate("demo", &v1).is_err(),
            "v1 must not regress a v3 file"
        );

        // Numbered ABOVE the floor (current_version + 1 = 4), it activates.
        let v4 = parse_mandate(&spec_example(4)).unwrap();
        assert!(reg.activate("demo", &v4).is_ok());
        assert_eq!(reg.current_version_per_chain("demo"), Some(4));
    }

    /// `activate`'s stale-activation guard is `if let Some(cv)`, and a `None`
    /// skips the comparison entirely. So an on-disk mandate whose version cannot
    /// be read must not leave the replay guard silent: a signed-but-superseded
    /// proposal must still be refused.
    #[test]
    fn a_mandate_whose_version_cannot_be_read_refuses_activation_rather_than_skipping_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.toml");
        let reg = registry_for(dir.path());

        // A live mandate reached v7 …
        std::fs::write(&path, spec_example(7)).unwrap();
        assert_eq!(reg.current_version_per_chain("demo"), Some(7));

        // … and then gains `[global.caps]` without yet writing `schema = "g1"`
        // (the hybrid).
        let hybrid = format!(
            "{}\n[global.caps]\nper_tx = \"10\"\ndaily_deployment = \"50\"\n",
            spec_example(7)
        );
        std::fs::write(&path, &hybrid).unwrap();

        // The floor is now unknown, and the REPORTING surface says so.
        assert_eq!(
            reg.current_version_per_chain("demo"),
            None,
            "an unreadable file has no readable version"
        );

        // A superseded v3: its signature is still valid because a signature
        // binds the bytes, not "this is still the latest".
        let stale = parse_mandate(&spec_example(3)).unwrap();
        let err = reg
            .activate("demo", &stale)
            .expect_err("a v3 must not activate while a v7 sits on disk unreadable")
            .to_string();
        assert!(
            err.contains("cannot be read") && err.contains("superseded"),
            "the refusal must say the floor is unknown, not that v3 is too low — \
             Orbit does not know that: {err}"
        );

        // Control: the guard is refusing because the floor is UNKNOWN, not
        // because it refuses everything. Restore a readable file and the same
        // proposal is judged on its version again.
        std::fs::write(&path, spec_example(7)).unwrap();
        let err = reg
            .activate("demo", &stale)
            .expect_err("v3 is still stale against a readable v7")
            .to_string();
        assert!(
            err.contains("stale activation refused"),
            "with the floor readable the ordinary comparison must run: {err}"
        );
        let fresh = parse_mandate(&spec_example(8)).unwrap();
        reg.activate("demo", &fresh)
            .expect("and a genuinely newer proposal still activates");
    }

    /// Every refusal path leaves the replay guard working: `slot_current_version`
    /// fails on the category (a file is there and its version cannot be read),
    /// not on the cause.
    #[test]
    fn every_refusal_that_hides_a_version_refuses_activation_too() {
        // (label, the document on disk) — each is refused by a different check.
        let shapes = [
            (
                "hybrid: [global] tables on a per-chain body",
                format!(
                    "{}\n[global.caps]\nper_tx = \"10\"\ndaily_deployment = \"50\"\n",
                    spec_example(7)
                ),
            ),
            (
                "tag-only: schema = \"g1\" on a per-chain body",
                spec_example(7).replace("[mandate]", "[mandate]\nschema = \"g1\""),
            ),
            (
                "corrupt: not TOML at all",
                "this is not a mandate".to_string(),
            ),
        ];

        for (label, on_disk) in shapes {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("demo.toml");
            let reg = registry_for(dir.path());

            // Establish that v7 reached the disk readably first, so a later
            // refusal is hiding a real floor.
            std::fs::write(&path, spec_example(7)).unwrap();
            assert_eq!(
                reg.current_version_per_chain("demo"),
                Some(7),
                "{label}: precondition"
            );

            std::fs::write(&path, &on_disk).unwrap();
            assert!(
                parse_mandate(&on_disk).is_err(),
                "{label}: fixture must actually be refused, or this row proves nothing"
            );

            let stale = parse_mandate(&spec_example(3)).unwrap();
            let err = reg
                .activate("demo", &stale)
                .expect_err("a superseded v3 must not activate over an unreadable v7")
                .to_string();
            assert!(
                err.contains("cannot be read") && err.contains("superseded"),
                "{label}: the guard must refuse for an UNKNOWN floor: {err}"
            );
        }
    }

    #[test]
    fn hot_reload_with_version_bump_and_bad_file_resilience() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.toml");
        let reg = registry_for(dir.path());

        std::fs::write(&path, spec_example(1)).unwrap();
        assert_eq!(
            reg.active_per_chain("demo", "OPEN")
                .unwrap()
                .mandate
                .version,
            1
        );

        // v2: picked up
        write_with_new_mtime(&path, &spec_example(2));
        assert_eq!(
            reg.active_per_chain("demo", "OPEN")
                .unwrap()
                .mandate
                .version,
            2
        );

        // bad TOML: old kept
        write_with_new_mtime(&path, "not [ valid");
        assert_eq!(
            reg.active_per_chain("demo", "OPEN")
                .unwrap()
                .mandate
                .version,
            2
        );

        // changed content, same version: rejected, old kept
        let mut same_version = spec_example(2);
        same_version = same_version.replace("\"500\"", "\"9999\"");
        write_with_new_mtime(&path, &same_version);
        let active = reg.active_per_chain("demo", "OPEN").unwrap();
        assert_eq!(active.mandate.version, 2);
        assert_eq!(active.caps.per_tx, "500");

        // v3 with the change: applied
        let v3 = spec_example(3).replace("\"500\"", "\"9999\"");
        write_with_new_mtime(&path, &v3);
        assert_eq!(
            reg.active_per_chain("demo", "OPEN").unwrap().caps.per_tx,
            "9999"
        );
    }

    #[test]
    fn activate_writes_file_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry_for(dir.path());
        let mut m = parse_mandate(&spec_example(1)).unwrap();
        m.mandate.activated_at = Some("2026-07-08T00:00:00Z".into());
        reg.activate("demo", &m).unwrap();
        let active = reg.active_per_chain("demo", "OPEN").unwrap();
        assert_eq!(active.mandate.version, 1);
        assert!(active.mandate.activated_at.is_some());
        assert!(dir.path().join("demo.toml").exists());
    }

    /// A revised (tightened) proposal is the one whose values end up active, and
    /// a stale pre-revision proposal, even one carrying a valid signature, is
    /// refused rather than regressing the mandate.
    #[test]
    fn revised_values_activate_and_stale_proposals_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry_for(dir.path());

        // Proposal A (pre-revision, loose cadence) and proposal B (revised,
        // tight cadence) — both version 1: revision happened before any
        // activation, so both were built against active_version 0.
        let mut loose = parse_mandate(&spec_example(1)).unwrap();
        loose.cadence.max_actions_per_hour = 100;
        loose.cadence.max_actions_per_day = 1000;
        let mut tight = parse_mandate(&spec_example(1)).unwrap();
        tight.cadence.max_actions_per_hour = 6;
        tight.cadence.max_actions_per_day = 20;

        // The revised proposal activates, and ITS values are what's active.
        reg.activate("demo", &tight).unwrap();
        let active = reg.active_per_chain("demo", "OPEN").unwrap();
        assert_eq!(
            active.cadence.max_actions_per_hour, 6,
            "revised cadence must be the active one"
        );
        assert_eq!(active.cadence.max_actions_per_day, 20);

        // The stale pre-revision proposal is refused (same version), and the
        // active mandate is untouched.
        let err = reg.activate("demo", &loose).unwrap_err();
        assert!(
            err.to_string().contains("stale activation refused"),
            "{err}"
        );
        assert_eq!(
            reg.active_per_chain("demo", "OPEN")
                .unwrap()
                .cadence
                .max_actions_per_hour,
            6
        );

        // A genuine post-activation revision (version bumped) still works.
        let mut v2 = parse_mandate(&spec_example(2)).unwrap();
        v2.cadence.max_actions_per_hour = 3;
        reg.activate("demo", &v2).unwrap();
        assert_eq!(
            reg.active_per_chain("demo", "OPEN")
                .unwrap()
                .cadence
                .max_actions_per_hour,
            3
        );
    }

    /// The stale-activation guard survives a restart: a fresh registry (no
    /// loaded state) must still read the on-disk version before accepting.
    #[test]
    fn stale_activation_guard_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        {
            let reg = registry_for(dir.path());
            reg.activate("demo", &parse_mandate(&spec_example(2)).unwrap())
                .unwrap();
        }
        let reg = registry_for(dir.path()); // fresh process, nothing loaded
        let err = reg
            .activate("demo", &parse_mandate(&spec_example(1)).unwrap())
            .unwrap_err();
        assert!(
            err.to_string().contains("stale activation refused"),
            "{err}"
        );
        reg.activate("demo", &parse_mandate(&spec_example(3)).unwrap())
            .unwrap();
    }
}

#[cfg(test)]
mod state_dir_seam_tests {
    use super::*;
    use crate::settings::Settings;

    fn settings_in(dir: &std::path::Path) -> Settings {
        let toml = r#"
[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
"#;
        let mut s: Settings = toml::from_str(toml).unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    /// A registry built from settings that carry their own state dir resolves
    /// mandate paths under that dir, not under the process-global `~/.orbit`.
    #[test]
    fn the_mandate_path_resolves_through_the_service_state_dir_not_the_process_home() {
        let dir = tempfile::tempdir().unwrap();
        let reg = MandateRegistry::new(&settings_in(dir.path()));
        let global = reg.global_path_for_test();
        assert!(
            global.starts_with(dir.path()),
            "the G1 path must sit under the service's state dir, got {}",
            global.display()
        );
        assert!(
            !global.starts_with(crate::settings::state_dir()),
            "the G1 path resolved into the operator's real state dir: {}",
            global.display()
        );
    }

    /// A mandate that exists in the real home is not visible to a service
    /// pointed at a tempdir.
    #[test]
    fn a_mandate_in_the_real_home_does_not_leak_into_a_tempdir_service() {
        let dir = tempfile::tempdir().unwrap();
        let reg = MandateRegistry::new(&settings_in(dir.path()));
        // Nothing was written under `dir`, so nothing must be found, even if a
        // valid ~/.orbit/mandates/global.toml exists.
        assert!(
            !reg.global_path_for_test().exists(),
            "a tempdir service must start with no G1 document"
        );
        assert!(
            reg.global_version_for_test().is_none(),
            "a G1 document from the real home leaked into a tempdir service"
        );
    }

    /// A mandate that is in the service's own state dir is still found.
    #[test]
    fn a_mandate_in_the_service_state_dir_is_still_found() {
        let dir = tempfile::tempdir().unwrap();
        let reg = MandateRegistry::new(&settings_in(dir.path()));
        let path = reg.global_path_for_test();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "placeholder").unwrap();
        assert!(
            path.exists() && path.starts_with(dir.path()),
            "the registry must look for G1 exactly where the service keeps it"
        );
        // And the resolver is stable: asking twice gives the same answer.
        let again = MandateRegistry::new(&settings_in(dir.path())).global_path_for_test();
        assert_eq!(again, path);
    }
}

/// Coverage counts only Safes whose setup is (or may be) under way; everything
/// else that reads the configured fleet is unchanged.
#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::policy::g1_runtime::SchemaState;
    use crate::settings::Settings;

    /// `old` is set up (it has a rootfile); `fresh` was just added to config
    /// and nothing for its setup has happened yet.
    fn settings_in(dir: &std::path::Path, fresh_rootfile: bool) -> Settings {
        let toml = format!(
            r#"
[safes.old]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/old.toml"
[safes.fresh]
chain = "base"
safe = "0x0000000000000000000000000000000000000003"
module = "0x0000000000000000000000000000000000000004"
{}
"#,
            if fresh_rootfile {
                "rootfile = \"local:/tmp/fresh.toml\""
            } else {
                ""
            }
        );
        let mut s: Settings = toml::from_str(&toml).unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    fn g1_naming(safes: &[&str], version: u64) -> GlobalMandate {
        let list = safes
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ");
        parse_global(&format!(
            "[mandate]\nschema = \"g1\"\nversion = {version}\nsafes = [{list}]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
        ))
        .unwrap()
    }

    /// The signed document names only `old`, written the way an earlier
    /// activation left it (activation refuses it now that `fresh` is in config).
    fn registry_with_doc(dir: &std::path::Path, settings: &Settings) -> MandateRegistry {
        let path = dir.join("mandates").join("global.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            toml::to_string_pretty(&g1_naming(&["old"], 3)).unwrap(),
        )
        .unwrap();
        MandateRegistry::with_global_path(settings, path)
    }

    fn write_record(dir: &std::path::Path, machine: &str) {
        let path = crate::onboard::zero_root_update::binding_path(dir, machine);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"{}").unwrap();
    }

    #[test]
    fn a_configured_safe_with_no_setup_does_not_make_the_fleet_mixed() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path(), false);
        let reg = registry_with_doc(dir.path(), &settings);
        assert_eq!(reg.schema_state(), SchemaState::Global);
        assert_eq!(reg.coverage(), vec!["old".to_string()]);
        // Everything else that reads the configured fleet still sees both.
        assert_eq!(reg.configured_safes(), ["fresh", "old"]);
    }

    #[test]
    fn a_setup_record_makes_the_safe_count_with_no_restart() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path(), false);
        let reg = registry_with_doc(dir.path(), &settings);
        assert_eq!(reg.schema_state(), SchemaState::Global);
        write_record(dir.path(), "fresh");
        assert_eq!(
            reg.schema_state(),
            SchemaState::Mixed {
                on_global: vec!["old".into()],
                on_per_chain: vec!["fresh".into()],
            }
        );
    }

    #[test]
    fn an_uninspectable_record_counts() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path(), false);
        let reg = registry_with_doc(dir.path(), &settings);
        std::fs::write(dir.path().join("onboarding-finalization"), b"x").unwrap();
        assert!(matches!(reg.schema_state(), SchemaState::Mixed { .. }));
    }

    /// A connected Safe, or one set up before the record existed, has a
    /// rootfile and no record: it counts.
    #[test]
    fn a_safe_with_a_rootfile_and_no_record_counts() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path(), true);
        let reg = registry_with_doc(dir.path(), &settings);
        assert!(matches!(reg.schema_state(), SchemaState::Mixed { .. }));
    }

    /// A rootfile linked at runtime (finalization, a hand edit) reaches
    /// coverage at the reload point, with no new registry.
    #[test]
    fn a_rootfile_linked_at_runtime_counts_after_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry_with_doc(dir.path(), &settings_in(dir.path(), false));
        assert_eq!(reg.schema_state(), SchemaState::Global);
        reg.refresh_coverage(&settings_in(dir.path(), true));
        assert!(matches!(reg.schema_state(), SchemaState::Mixed { .. }));
    }

    /// Activation stays strict: every CONFIGURED Safe, set up or not.
    #[test]
    fn activation_accepts_a_document_naming_a_safe_not_yet_set_up() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path(), false);
        let reg =
            MandateRegistry::with_global_path(&settings, dir.path().join("mandates/global.toml"));
        assert!(reg.activate_global(&g1_naming(&["old"], 1)).is_err());
        reg.activate_global(&g1_naming(&["fresh", "old"], 2))
            .expect("a document naming a configured-but-not-set-up Safe activates");
        assert_eq!(reg.schema_state(), SchemaState::Global);
    }

    /// A document naming a Safe that is not configured is refused at activation:
    /// every consumer looks Safes up by configured key, so that entry would
    /// govern nothing readable.
    #[test]
    fn activation_refuses_a_document_naming_an_unknown_safe() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path(), false);
        let reg =
            MandateRegistry::with_global_path(&settings, dir.path().join("mandates/global.toml"));
        let e = reg
            .activate_global(&g1_naming(&["fresh", "old", "elsewhere"], 1))
            .unwrap_err();
        assert!(e.to_string().contains("elsewhere"), "{e}");
    }
    /// `old` is set up; `fresh` is signed before it exists, at its predicted
    /// address on Base.
    fn predicted_doc(settings: &Settings, version: u64) -> GlobalMandate {
        use crate::policy::overlay_scope::{OverlayScope, SafeBinding};
        let mut d = g1_naming(&["old", "fresh"], version);
        d.overlay_scope = Some(
            OverlayScope::from_settings(&["old".into()], settings)
                .unwrap()
                .with_predicted([(
                    "fresh".to_string(),
                    SafeBinding {
                        chain: "base".into(),
                        chain_id: 8453,
                        safe: "0x0000000000000000000000000000000000000003"
                            .parse()
                            .unwrap(),
                        predicted: true,
                    },
                )])
                .unwrap(),
        );
        d
    }

    fn only_old(dir: &std::path::Path) -> Settings {
        let mut s = settings_in(dir, false);
        s.machines.remove("fresh");
        s
    }

    /// Activation accepts the predicted entry while the Safe isn't configured;
    /// once it is (same identity), the fleet is Global after its setup record
    /// exists, never Mixed, and no restart is needed beyond the rebuild the new
    /// Safe already causes.
    #[test]
    fn a_predicted_safe_is_global_once_recorded_never_mixed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mandates/global.toml");
        let before = only_old(dir.path());
        let reg = MandateRegistry::with_global_path(&before, path.clone());
        reg.activate_global(&predicted_doc(&before, 1))
            .expect("a Safe not created yet doesn't block activation");
        assert_eq!(reg.schema_state(), SchemaState::Global);
        let view = reg.active_global().unwrap();
        assert_eq!(view.mandate.safes, ["old"]);
        // The file keeps the signed bytes, the predicted entry included.
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("predicted = true"), "{on_disk}");
        // Created at exactly the predicted address: config gains it and the
        // registry is rebuilt; the setup record makes it count.
        let after = settings_in(dir.path(), false);
        let reg = MandateRegistry::with_global_path(&after, path);
        write_record(dir.path(), "fresh");
        assert_eq!(reg.schema_state(), SchemaState::Global);
        let view = reg.active_global().unwrap();
        assert!(crate::policy::g1_runtime::names_safe(&view, "fresh"));
        crate::policy::overlay_scope::validate_settings(&view, &after).unwrap();
    }

    /// Created at another address: the entry never matches; the name is
    /// configured, so validation refuses increases fleet-wide.
    #[test]
    fn a_predicted_safe_created_elsewhere_refuses_increases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mandates/global.toml");
        let before = only_old(dir.path());
        MandateRegistry::with_global_path(&before, path.clone())
            .activate_global(&predicted_doc(&before, 1))
            .unwrap();
        let mut after = settings_in(dir.path(), false);
        after.machines.get_mut("fresh").unwrap().safe =
            "0x00000000000000000000000000000000000000ff"
                .parse()
                .unwrap();
        let reg = MandateRegistry::with_global_path(&after, path);
        let view = reg.active_global().unwrap();
        assert!(crate::policy::overlay_scope::validate_settings(&view, &after).is_err());
    }

    /// With a predicted entry, only a zero-address placeholder may be left out.
    /// A configured Safe whose chain doesn't resolve is never covered by
    /// omission: activation refuses.
    #[test]
    fn a_safe_on_an_unresolvable_chain_is_never_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = only_old(dir.path());
        let mut odd = settings.machines["old"].clone();
        odd.chain = "no-such-chain".into();
        odd.safe = "0x0000000000000000000000000000000000000077"
            .parse()
            .unwrap();
        settings.machines.insert("odd".into(), odd);
        let reg = MandateRegistry::with_global_path(&settings, dir.path().join("mandates/g.toml"));
        let e = reg
            .activate_global(&predicted_doc(&only_old(dir.path()), 1))
            .unwrap_err();
        assert!(e.to_string().contains("odd"), "{e}");
        // A placeholder (no address yet) may be left out.
        let mut settings = only_old(dir.path());
        let mut placeholder = settings.machines["old"].clone();
        placeholder.safe = alloy::primitives::Address::ZERO;
        settings.machines.insert("my-safe".into(), placeholder);
        let reg = MandateRegistry::with_global_path(&settings, dir.path().join("mandates/h.toml"));
        reg.activate_global(&predicted_doc(&only_old(dir.path()), 1))
            .expect("a placeholder holds nothing to govern");
    }

    /// A non-predicted entry for an unknown Safe is still refused.
    #[test]
    fn activation_still_refuses_an_unknown_safe_that_is_not_predicted() {
        let dir = tempfile::tempdir().unwrap();
        let before = only_old(dir.path());
        let reg = MandateRegistry::with_global_path(&before, dir.path().join("mandates/g.toml"));
        let mut d = predicted_doc(&before, 1);
        let scope = d.overlay_scope.as_mut().unwrap();
        scope.safes.get_mut("fresh").unwrap().predicted = false;
        scope.version = 1;
        assert!(reg.activate_global(&d).is_err());
    }
}

/// Every coverage comparison uses the shared `same_safe` rule, so a Safe the
/// limits name by checksum address and the config names in lower case is the
/// same Safe everywhere.
#[cfg(test)]
mod same_safe_coverage_tests {
    use super::*;
    use crate::policy::g1_runtime::SchemaState;

    const LOWER: &str = "0xabcdef0000000000000000000000000000000001";
    const CHECKSUM: &str = "0xABCDEF0000000000000000000000000000000001";

    fn settings_in(dir: &std::path::Path) -> Settings {
        let toml = format!(
            r#"
[safes."{LOWER}"]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"
"#
        );
        let mut s: Settings = toml::from_str(&toml).unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    fn doc() -> GlobalMandate {
        parse_global(&format!(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"{CHECKSUM}\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
        ))
        .unwrap()
    }

    #[test]
    fn a_checksummed_name_covers_a_lower_case_config_key() {
        let dir = tempfile::tempdir().unwrap();
        let reg = MandateRegistry::with_global_path(
            &settings_in(dir.path()),
            dir.path().join("mandates/global.toml"),
        );
        reg.activate_global(&doc())
            .expect("activation sees the Safe as covered");
        assert_eq!(reg.schema_state(), SchemaState::Global);
        // Every consumer reads the configured key; the file keeps the signed
        // bytes.
        assert_eq!(reg.active_global().unwrap().mandate.safes, vec![LOWER]);
        let on_disk = std::fs::read_to_string(dir.path().join("mandates/global.toml")).unwrap();
        assert!(on_disk.contains(CHECKSUM), "{on_disk}");
        // A restart reads the same view from the file.
        let again = MandateRegistry::with_global_path(
            &settings_in(dir.path()),
            dir.path().join("mandates/global.toml"),
        );
        assert_eq!(again.active_global().unwrap().mandate.safes, vec![LOWER]);
    }
}

/// Coverage comparisons are exact on configured keys. Two configured keys that
/// are the same address in different letter case are ambiguous: a document
/// naming one of them never covers the other through a looser match.
#[cfg(test)]
mod case_collision_tests {
    use super::*;
    use crate::policy::g1_runtime::SchemaState;

    pub(crate) const UPPER: &str = "0xABCDEF0000000000000000000000000000000001";
    pub(crate) const LOWER: &str = "0xabcdef0000000000000000000000000000000001";

    fn settings_in(dir: &std::path::Path) -> Settings {
        let toml = format!(
            r#"
[safes."{UPPER}"]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/base.toml"
[safes."{LOWER}"]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000003"
rootfile = "local:/tmp/mainnet.toml"
"#
        );
        let mut s: Settings = toml::from_str(&toml).unwrap();
        s.state_dir = Some(dir.to_path_buf());
        s
    }

    fn doc(safes: &[&str], version: u64) -> GlobalMandate {
        let list = safes
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ");
        parse_global(&format!(
            "[mandate]\nschema = \"g1\"\nversion = {version}\nsafes = [{list}]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n"
        ))
        .unwrap()
    }

    /// The document names only the upper-case key, written the way a hand edit
    /// left it.
    #[test]
    fn a_document_naming_one_colliding_key_does_not_cover_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path());
        let path = dir.path().join("mandates").join("global.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, toml::to_string_pretty(&doc(&[UPPER], 3)).unwrap()).unwrap();
        let reg = MandateRegistry::with_global_path(&settings, path);
        assert_eq!(
            reg.schema_state(),
            SchemaState::Mixed {
                on_global: vec![UPPER.into()],
                on_per_chain: vec![LOWER.into()],
            }
        );
    }

    #[test]
    fn activation_refuses_a_document_naming_one_colliding_key() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_in(dir.path());
        let reg =
            MandateRegistry::with_global_path(&settings, dir.path().join("mandates/global.toml"));
        let e = reg.activate_global(&doc(&[UPPER], 1)).unwrap_err();
        assert!(e.to_string().contains(LOWER), "{e}");
        // A third spelling matches both keys: it renames to neither, and
        // covers neither.
        let third = "0xAbCdEf0000000000000000000000000000000001";
        assert!(reg.activate_global(&doc(&[third], 2)).is_err());
        // Naming both exactly is a document signed for both.
        reg.activate_global(&doc(&[UPPER, LOWER], 3))
            .expect("both colliding keys named exactly");
        assert_eq!(reg.schema_state(), SchemaState::Global);
    }
}
