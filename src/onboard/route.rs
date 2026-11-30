//! What the operator declared about which route they are on, not a chain measurement. It may
//! disagree with `get_onboarding_status`; neither overwrites the other. The store root is
//! always passed in.

use std::path::PathBuf;

/// The four situations. The spellings are persisted in the `onboarding-route` file; renaming
/// one orphans declarations already on disk, which read back as "nothing declared".
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// No Safe yet — Orbit's operator deploys one and hands it over.
    QuickSetup,
    /// A Safe exists; the makinaX module is not deployed or not enabled.
    HaveSafe,
    /// Both exist; configure, compose, sign and fund.
    HaveSafeAndModule,
    /// The same Safe, on another chain.
    AddChain,
}

impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Route::QuickSetup => "quick_setup",
            Route::HaveSafe => "have_safe",
            Route::HaveSafeAndModule => "have_safe_and_module",
            Route::AddChain => "add_chain",
        }
    }
}

/// What a declaration is about: the chain while no Safe exists, the `[safes.<name>]` entry
/// once one does. That entry is already a (Safe, chain) pair, so several Safes on one chain
/// key separately.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Target {
    /// Before any Safe exists for it.
    Chain(String),
    /// A `[safes.<name>]` block, by name: the name config, the CLI and the console all use.
    Safe(String),
}

impl Target {
    /// `chain` / `safe` — a directory each, so a chain named `x` and a Safe
    /// entry named `x` can never collide on one path.
    fn kind_dir(&self) -> &'static str {
        match self {
            Target::Chain(_) => "chain",
            Target::Safe(_) => "safe",
        }
    }

    fn name(&self) -> &str {
        match self {
            Target::Chain(n) | Target::Safe(n) => n,
        }
    }

    /// How it reads in a refusal a person has to act on.
    pub fn describe(&self) -> String {
        match self {
            Target::Chain(n) => format!("chain `{n}`"),
            Target::Safe(n) => format!("[safes.{n}]"),
        }
    }
}

/// The user's answer and when they gave it; the time lets a reader judge a declaration made
/// before a Safe existed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Declaration {
    pub route: Route,
    /// Recorded in the file as well as its path, so a moved, restored or copied file is
    /// detectable rather than silently authoritative.
    pub target: Target,
    pub declared_at_unix: i64,
}

/// What [`Store::migrate`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Migration {
    /// The declaration moved from the old key to the new one.
    Moved,
    /// The new key already held it and the old one was gone: a re-run of a
    /// migration that already finished.
    AlreadyThere,
    /// Both keys held the SAME declaration — the crash window — and the old
    /// one has now been removed. Re-running is how this is repaired.
    Completed,
    /// Neither key held anything (a normal state, not an error).
    NothingDeclared,
}

/// `<root>/<chain|safe>/<name>.json`.
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// The root is always passed in; there is no state-dir convenience constructor.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Names come from config and chain keys; the path component is kept tame like the
    /// credential, package and quick-setup stores.
    fn tame(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    fn path(&self, target: &Target) -> PathBuf {
        self.root
            .join(target.kind_dir())
            .join(format!("{}.json", Self::tame(target.name())))
    }

    /// Where a declaration lives, so a surface can name the file.
    pub fn path_for(&self, target: &Target) -> PathBuf {
        self.path(target)
    }

    /// The declaration for exactly this target, if any. A file that records a different target
    /// is an error, never `Ok(None)`.
    pub fn get(&self, target: &Target) -> crate::Result<Option<Declaration>> {
        let path = self.path(target);
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&path)?;
        let declaration: Declaration = serde_json::from_str(&raw).map_err(|e| {
            crate::Error::Config(format!(
                "the route declaration at {} is unreadable: {e}. It is NOT treated as absent — a \
                 corrupt file would otherwise silently return Orbit to guessing.",
                path.display()
            ))
        })?;
        if &declaration.target != target {
            return Err(crate::Error::Config(format!(
                "the route declaration at {} records {}, but it was loaded as {}. The file was \
                 moved, hand-edited, or copied from another state dir; resolve it by hand rather \
                 than routing one target on another's declaration.",
                path.display(),
                declaration.target.describe(),
                target.describe(),
            )));
        }
        Ok(Some(declaration))
    }

    /// Record the declaration, replacing any previous answer.
    pub fn put(&self, target: &Target, route: Route, now_unix: i64) -> crate::Result<Declaration> {
        let declaration = Declaration {
            route,
            target: target.clone(),
            declared_at_unix: now_unix,
        };
        self.write(&declaration)?;
        Ok(declaration)
    }

    fn write(&self, declaration: &Declaration) -> crate::Result<()> {
        let path = self.path(&declaration.target);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(declaration)
            .map_err(|e| crate::Error::Config(format!("serialize route declaration: {e}")))?;
        std::fs::write(&path, body)?;
        Ok(())
    }

    /// Move a declaration from the chain-keyed target to the Safe-keyed one when quick setup
    /// writes the `[safes.<name>]` entry.
    ///
    /// The new key is written before the old is removed, so both keys present is the expected
    /// crash residue: the same route on both finishes the migration; different routes are an
    /// error naming both files, resolved in favour of neither. A hand-added `[safes.*]` entry
    /// does not trigger this, and the chain declaration beside it is never reconciled.
    pub fn migrate(&self, from: &Target, to: &Target) -> crate::Result<Migration> {
        let old = self.get(from)?;
        let new = self.get(to)?;
        match (old, new) {
            (None, None) => Ok(Migration::NothingDeclared),
            (None, Some(_)) => Ok(Migration::AlreadyThere),
            (Some(old), None) => {
                self.write(&Declaration {
                    route: old.route,
                    target: to.clone(),
                    declared_at_unix: old.declared_at_unix,
                })?;
                std::fs::remove_file(self.path(from))?;
                Ok(Migration::Moved)
            }
            (Some(old), Some(new)) if old.route == new.route => {
                std::fs::remove_file(self.path(from))?;
                Ok(Migration::Completed)
            }
            (Some(old), Some(new)) => Err(crate::Error::Config(format!(
                "two route declarations disagree: {} says `{}` and {} says `{}`. They are NOT \
                 merged — only you know which is current. Delete the wrong one and re-run. \
                 (Declared {} and {}.)",
                self.path(from).display(),
                old.route.label(),
                self.path(to).display(),
                new.route.label(),
                old.declared_at_unix,
                new.declared_at_unix,
            ))),
        }
    }

    /// Every declaration on disk, for surfaces that present context. Unreadable files are
    /// reported, never skipped.
    pub fn all(&self) -> Vec<(Target, crate::Result<Declaration>)> {
        let mut out = Vec::new();
        for (kind, build) in [
            ("chain", Target::Chain as fn(String) -> Target),
            ("safe", Target::Safe as fn(String) -> Target),
        ] {
            let dir = self.root.join(kind);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_none_or(|x| x != "json") {
                    continue;
                }
                let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().to_string()) else {
                    continue;
                };
                let target = build(stem);
                let loaded = self.get(&target).and_then(|o| {
                    o.ok_or_else(|| {
                        crate::Error::Config(format!(
                            "{} vanished between listing and reading",
                            p.display()
                        ))
                    })
                });
                out.push((target, loaded));
            }
        }
        out.sort_by_key(|a| a.0.describe());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::new(dir.path().join("onboarding-route"));
        (dir, s)
    }

    /// Pins the persisted spellings on the literals, not a round trip, which would pass under
    /// any consistent rename.
    #[test]
    fn route_spellings_are_the_persisted_literals() {
        for (route, wire) in [
            (Route::QuickSetup, "quick_setup"),
            (Route::HaveSafe, "have_safe"),
            (Route::HaveSafeAndModule, "have_safe_and_module"),
            (Route::AddChain, "add_chain"),
        ] {
            assert_eq!(route.label(), wire);
            assert_eq!(
                serde_json::to_value(route).unwrap(),
                serde_json::Value::String(wire.into()),
                "the JSON spelling is what crosses to the console"
            );
        }
    }

    #[test]
    fn a_declaration_round_trips_and_records_when_it_was_made() {
        let (_d, s) = store();
        let t = Target::Chain("base".into());
        assert_eq!(s.get(&t).unwrap(), None, "nothing declared yet");
        s.put(&t, Route::QuickSetup, 1_700_000_000).unwrap();
        let got = s.get(&t).unwrap().expect("declared");
        assert_eq!(got.route, Route::QuickSetup);
        assert_eq!(got.target, t);
        assert_eq!(got.declared_at_unix, 1_700_000_000);
    }

    /// A chain and a Safe entry may share a name. They must not share a file.
    #[test]
    fn a_chain_and_a_safe_with_the_same_name_are_different_targets() {
        let (_d, s) = store();
        let chain = Target::Chain("base".into());
        let safe = Target::Safe("base".into());
        s.put(&chain, Route::QuickSetup, 1).unwrap();
        s.put(&safe, Route::HaveSafeAndModule, 2).unwrap();
        assert_ne!(s.path_for(&chain), s.path_for(&safe));
        assert_eq!(s.get(&chain).unwrap().unwrap().route, Route::QuickSetup);
        assert_eq!(
            s.get(&safe).unwrap().unwrap().route,
            Route::HaveSafeAndModule
        );
    }

    /// A file whose contents name another target is an error, not absent.
    #[test]
    fn a_declaration_filed_under_the_wrong_name_is_an_error_not_absent() {
        let (_d, s) = store();
        let real = Target::Chain("base".into());
        s.put(&real, Route::HaveSafe, 1).unwrap();
        // Copy it to another target's path, exactly as a restored backup or a
        // copied state dir would.
        let other = Target::Chain("ethereum".into());
        std::fs::create_dir_all(s.path_for(&other).parent().unwrap()).unwrap();
        std::fs::copy(s.path_for(&real), s.path_for(&other)).unwrap();
        let e = s.get(&other).unwrap_err().to_string();
        assert!(e.contains("chain `base`"), "names what it found: {e}");
        assert!(e.contains("chain `ethereum`"), "names what was asked: {e}");
    }

    #[test]
    fn re_declaring_replaces_because_only_the_user_knows_which_intent_is_current() {
        let (_d, s) = store();
        let t = Target::Chain("base".into());
        s.put(&t, Route::QuickSetup, 1).unwrap();
        s.put(&t, Route::HaveSafe, 2).unwrap();
        let got = s.get(&t).unwrap().unwrap();
        assert_eq!(got.route, Route::HaveSafe);
        assert_eq!(got.declared_at_unix, 2);
    }

    // ── re-key ──────────────────────────────────────────────────────────────

    #[test]
    fn migrate_moves_the_declaration_to_the_safe_key_and_keeps_when_it_was_made() {
        let (_d, s) = store();
        let from = Target::Chain("base".into());
        let to = Target::Safe("demo".into());
        s.put(&from, Route::QuickSetup, 1_700_000_000).unwrap();

        assert_eq!(s.migrate(&from, &to).unwrap(), Migration::Moved);
        assert_eq!(s.get(&from).unwrap(), None, "the stale key is gone");
        let got = s.get(&to).unwrap().expect("moved");
        assert_eq!(got.route, Route::QuickSetup);
        assert_eq!(
            got.declared_at_unix, 1_700_000_000,
            "the declaration keeps WHEN THE USER SPOKE, not when Orbit filed it"
        );
    }

    /// Re-running quick setup is how it resumes, so re-running the migration
    /// must be a no-op rather than an error.
    #[test]
    fn migrate_is_idempotent_when_it_already_finished() {
        let (_d, s) = store();
        let from = Target::Chain("base".into());
        let to = Target::Safe("demo".into());
        s.put(&from, Route::QuickSetup, 1).unwrap();
        assert_eq!(s.migrate(&from, &to).unwrap(), Migration::Moved);
        assert_eq!(
            s.migrate(&from, &to).unwrap(),
            Migration::AlreadyThere,
            "a second run must not fail"
        );
        assert_eq!(s.get(&to).unwrap().unwrap().route, Route::QuickSetup);
    }

    /// The new key is written before the old is removed, so a crash in between leaves both
    /// present; re-running repairs it.
    #[test]
    fn migrate_finishes_an_interrupted_run_rather_than_refusing_it() {
        let (_d, s) = store();
        let from = Target::Chain("base".into());
        let to = Target::Safe("demo".into());
        // Exactly the residue: same route under both keys.
        s.put(&from, Route::QuickSetup, 1).unwrap();
        s.put(&to, Route::QuickSetup, 1).unwrap();

        assert_eq!(s.migrate(&from, &to).unwrap(), Migration::Completed);
        assert_eq!(s.get(&from).unwrap(), None);
        assert_eq!(s.get(&to).unwrap().unwrap().route, Route::QuickSetup);
    }

    /// Two declarations that disagree are a conflict, not a crash residue.
    #[test]
    fn migrate_refuses_to_merge_two_declarations_that_disagree() {
        let (_d, s) = store();
        let from = Target::Chain("base".into());
        let to = Target::Safe("demo".into());
        s.put(&from, Route::QuickSetup, 1).unwrap();
        s.put(&to, Route::HaveSafeAndModule, 2).unwrap();

        let e = s.migrate(&from, &to).unwrap_err().to_string();
        assert!(
            e.contains("quick_setup") && e.contains("have_safe_and_module"),
            "it must name BOTH routes, or the reader cannot tell which to keep: {e}"
        );
        assert!(e.contains("NOT merged"), "{e}");
        // The error names both colliding keys by path.
        assert!(
            e.contains(&s.path_for(&from).display().to_string()),
            "the refusal must name the source file: {e}"
        );
        assert!(
            e.contains(&s.path_for(&to).display().to_string()),
            "the refusal must name the destination file: {e}"
        );
        // And nothing was resolved behind the refusal.
        assert_eq!(s.get(&from).unwrap().unwrap().route, Route::QuickSetup);
        assert_eq!(s.get(&to).unwrap().unwrap().route, Route::HaveSafeAndModule);
    }

    #[test]
    fn migrate_with_nothing_declared_is_not_an_error() {
        let (_d, s) = store();
        assert_eq!(
            s.migrate(&Target::Chain("base".into()), &Target::Safe("demo".into()))
                .unwrap(),
            Migration::NothingDeclared
        );
    }

    /// A hand-added `[safes.*]` triggers no migration, and the store does not reconcile the
    /// leftover chain declaration.
    #[test]
    fn a_hand_added_safe_entry_leaves_the_chain_declaration_alone() {
        let (_d, s) = store();
        let chain = Target::Chain("base".into());
        s.put(&chain, Route::QuickSetup, 1).unwrap();

        // No migrate call: nothing in Orbit ran. Reading the Safe target
        // must report "never declared" rather than inheriting the chain's.
        assert_eq!(
            s.get(&Target::Safe("demo".into())).unwrap(),
            None,
            "a Safe target must not inherit a chain's declaration"
        );
        assert_eq!(
            s.get(&chain).unwrap().unwrap().route,
            Route::QuickSetup,
            "and the chain declaration is untouched — PR B surfaces the \
             disagreement, it is not resolved here"
        );
    }

    /// The key is the onboarding target, not the chain: under a chain key a second Safe on the
    /// same chain would silently inherit the first's route. Asserted as an absence.
    #[test]
    fn a_second_safe_on_the_same_chain_starts_undeclared() {
        let (_d, s) = store();
        let first = Target::Safe("treasury".into());
        let second = Target::Safe("trading".into());
        s.put(&first, Route::HaveSafeAndModule, 1).unwrap();

        assert_eq!(
            s.get(&second).unwrap(),
            None,
            "a second Safe must start undeclared, not inherit the first's route"
        );
        // And declaring the second leaves the first exactly as it was.
        s.put(&second, Route::HaveSafe, 2).unwrap();
        assert_eq!(
            s.get(&first).unwrap().unwrap().route,
            Route::HaveSafeAndModule
        );
        assert_eq!(s.get(&second).unwrap().unwrap().route, Route::HaveSafe);
        assert_ne!(s.path_for(&first), s.path_for(&second));
    }

    #[test]
    fn all_lists_every_target_and_reports_unreadable_files_rather_than_skipping() {
        let (_d, s) = store();
        s.put(&Target::Chain("base".into()), Route::QuickSetup, 1)
            .unwrap();
        s.put(&Target::Safe("demo".into()), Route::HaveSafe, 2)
            .unwrap();
        // A corrupt third file is reported, not skipped.
        let broken = s.path_for(&Target::Safe("broken".into()));
        std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
        std::fs::write(&broken, "{ not json").unwrap();

        let all = s.all();
        assert_eq!(
            all.len(),
            3,
            "the corrupt file is listed, not dropped: {all:?}"
        );
        let broken_row = all
            .iter()
            .find(|(t, _)| t == &Target::Safe("broken".into()))
            .expect("listed");
        assert!(broken_row.1.is_err(), "and it is reported as unreadable");
    }

    #[test]
    fn all_on_an_empty_store_is_empty_rather_than_an_error() {
        let (_d, s) = store();
        assert!(s.all().is_empty());
    }
}
