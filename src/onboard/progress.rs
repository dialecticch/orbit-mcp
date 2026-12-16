//! What the run is doing right now, published as each step begins, as a file, because the process
//! that runs setup is often not the one serving the rail. A leftover marker must not read as
//! "executing forever".

use super::quick_setup::{QuickSetupState, Store};
use crate::single_instance::ProcessStamp;

/// The marker a run leaves while it is on a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub state: QuickSetupState,
    /// The chain this run is for. Recorded even though the path encodes it: a file that cannot
    /// prove what it is about can be moved, restored or copied into meaning something else.
    pub chain: String,
    /// Unix seconds when the step began.
    pub since_unix: u64,
    /// Who wrote it, so a reader can ask whether they are still there.
    pub by: ProcessStamp,
}

impl Marker {
    fn encode(&self) -> String {
        let mut v = serde_json::Map::new();
        v.insert("state".into(), serde_json::json!(self.state.label()));
        v.insert("chain".into(), serde_json::json!(self.chain));
        v.insert("since_unix".into(), serde_json::json!(self.since_unix));
        v.insert("pid".into(), serde_json::json!(self.by.pid));
        if let Some(s) = &self.by.start {
            v.insert("start".into(), serde_json::json!(s));
        }
        serde_json::Value::Object(v).to_string()
    }

    fn decode(buf: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(buf.trim()).ok()?;
        let label = v.get("state")?.as_str()?;
        // The label is matched back to a state rather than parsed loosely: a marker naming a step
        // this build does not have is not a step this build can report progress on.
        let state = QuickSetupState::ORDER
            .into_iter()
            .find(|s| s.label() == label)?;
        Some(Self {
            state,
            chain: v.get("chain")?.as_str()?.to_string(),
            since_unix: v.get("since_unix").and_then(|n| n.as_u64()).unwrap_or(0),
            by: ProcessStamp {
                pid: u32::try_from(v.get("pid")?.as_u64()?).ok()?,
                start: v.get("start").and_then(|s| s.as_str()).map(str::to_string),
            },
        })
    }
}

/// What a reader finds: three answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Running {
    /// A live process is on this step right now. The only answer that
    /// justifies telling a reader that work is underway.
    Live(Marker),
    /// A marker exists and the process that wrote it is gone: a run crashed, or the machine
    /// restarted, part-way through this step.
    ///
    /// Not folded into [`Running::None`]: "nothing is running" invites starting a run, while this
    /// says a run was on this step and stopped there, which for an irreversible step is the
    /// difference between a clean start and a second Safe. The verdicts still decide what happened,
    /// because the chain outranks any marker.
    Abandoned(Marker),
    /// No marker. Nothing is running and nothing crashed mid-step.
    None,
}

/// Read what (if anything) is running for `chain`.
///
/// Never an error: an unreadable or unparseable marker answers [`Running::None`], because a marker
/// is evidence a rail may add, and failing a whole rail over a scratch file would hide a setup the
/// reader can otherwise see. This differs from `Store::get`, which refuses an unreadable receipt: a
/// receipt is evidence a step happened, while a marker only says what is happening now and is
/// re-derived by the next run.
pub fn read(store: &Store, chain: &str) -> Running {
    let path = store.running_path(chain);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Running::None;
    };
    let Some(m) = Marker::decode(&raw) else {
        return Running::None;
    };
    // A marker that does not name this chain is not this chain's marker (a copied state directory
    // produces exactly this).
    if m.chain != chain {
        return Running::None;
    }
    if m.by.is_live() {
        Running::Live(m)
    } else {
        Running::Abandoned(m)
    }
}

/// Publishes a step as it begins and clears the marker when the run ends.
///
/// The clearing is a `Drop`, because `run_quick_setup` returns from several places (a refusal, a
/// halt, a wait, completion) and may panic; a `clear` at the end of the happy path would leave a
/// marker behind on every other path.
pub struct Publisher<'a> {
    store: &'a Store,
    chain: String,
    /// `false` once anything has been written, so a publisher that never ran a step does not delete
    /// a marker belonging to somebody else's run.
    published: bool,
}

impl<'a> Publisher<'a> {
    pub fn new(store: &'a Store, chain: &str) -> Self {
        Self {
            store,
            chain: chain.to_string(),
            published: false,
        }
    }

    /// Record that `state` is starting now.
    ///
    /// Best-effort: a run must not fail because it could not write a progress note.
    pub fn begin(&mut self, state: QuickSetupState) {
        let m = Marker {
            state,
            chain: self.chain.clone(),
            since_unix: now_unix(),
            by: ProcessStamp::for_this_process(),
        };
        let path = self.store.running_path(&self.chain);
        if crate::atomic_file::write_atomic(&path, m.encode().as_bytes()).is_ok() {
            self.published = true;
        }
    }
}

impl Drop for Publisher<'_> {
    fn drop(&mut self) {
        if self.published {
            let _ = std::fs::remove_file(self.store.running_path(&self.chain));
        }
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::new(d.path());
        (d, s)
    }

    /// The marker's path can never be mistaken for a receipt's.
    ///
    /// Asserted over `ORDER` rather than argued from the `_` prefix.
    #[test]
    fn the_run_marker_cannot_collide_with_any_state_receipt() {
        let (_d, s) = store();
        let marker = s.running_path("base");
        for state in QuickSetupState::ORDER {
            assert_ne!(
                s.path_for("base", state),
                marker,
                "the run marker shares a path with the `{}` receipt — one would \
                 overwrite the other",
                state.label()
            );
        }
    }

    #[test]
    fn a_published_step_reads_back_live_and_clears_on_drop() {
        let (_d, s) = store();
        assert_eq!(read(&s, "base"), Running::None, "nothing published yet");

        {
            let mut p = Publisher::new(&s, "base");
            p.begin(QuickSetupState::SafeDeployed);
            match read(&s, "base") {
                Running::Live(m) => {
                    assert_eq!(m.state, QuickSetupState::SafeDeployed);
                    assert_eq!(m.chain, "base");
                    assert_eq!(m.by.pid, std::process::id());
                }
                other => {
                    panic!("this process is alive, so its own marker must read Live: {other:?}")
                }
            }
        }

        assert_eq!(
            read(&s, "base"),
            Running::None,
            "the marker outlived the publisher — every early return and panic in the runner \
             would leave one behind"
        );
    }

    /// The marker is written whole, through a temporary file, and no temporary file is left behind.
    #[test]
    fn a_published_step_leaves_only_the_marker_in_the_folder() {
        let (_d, s) = store();
        let mut p = Publisher::new(&s, "base");
        p.begin(QuickSetupState::CollectInputs);
        p.begin(QuickSetupState::SafeDeployed);
        let marker = s.running_path("base");
        let names: Vec<_> = std::fs::read_dir(marker.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(
            names,
            vec![marker],
            "a temporary file was left beside the marker"
        );
        match read(&s, "base") {
            Running::Live(m) => assert_eq!(m.state, QuickSetupState::SafeDeployed),
            other => panic!("the second step must replace the first whole: {other:?}"),
        }
    }

    /// A marker whose writer is gone must not read as running.
    #[test]
    fn a_marker_from_a_dead_process_is_abandoned_and_never_live() {
        let (_d, s) = store();
        // pid 1 exists on every unix, so this is not a liveness test by absence: the start token is
        // what makes it a different process instance.
        let m = Marker {
            state: QuickSetupState::ModuleDeployed,
            chain: "base".into(),
            since_unix: 1,
            by: ProcessStamp {
                pid: 1,
                start: Some("a start token from a process that is long gone".into()),
            },
        };
        let path = s.running_path("base");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, m.encode()).unwrap();

        match read(&s, "base") {
            Running::Abandoned(got) => assert_eq!(got.state, QuickSetupState::ModuleDeployed),
            other => panic!("a dead writer's marker read as {other:?}"),
        }
    }

    /// The same marker with this process's stamp reads `Live`; guards against a `read` that
    /// answered `Abandoned` unconditionally.
    #[test]
    fn the_same_marker_with_a_live_stamp_reads_live() {
        let (_d, s) = store();
        let m = Marker {
            state: QuickSetupState::ModuleDeployed,
            chain: "base".into(),
            since_unix: 1,
            by: ProcessStamp::for_this_process(),
        };
        let path = s.running_path("base");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, m.encode()).unwrap();
        assert!(matches!(read(&s, "base"), Running::Live(_)));
    }

    /// A marker copied from another chain's directory is not this chain's.
    #[test]
    fn a_marker_naming_another_chain_is_not_read_as_this_chains() {
        let (_d, s) = store();
        let m = Marker {
            state: QuickSetupState::SafeDeployed,
            chain: "ethereum".into(),
            since_unix: 1,
            by: ProcessStamp::for_this_process(),
        };
        let path = s.running_path("base");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, m.encode()).unwrap();
        assert_eq!(
            read(&s, "base"),
            Running::None,
            "a marker written for `ethereum` was reported as `base` progress"
        );
    }

    #[test]
    fn a_corrupt_marker_is_none_rather_than_an_error() {
        let (_d, s) = store();
        let path = s.running_path("base");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(read(&s, "base"), Running::None);
    }

    /// A marker naming a step this build does not have is refused, not guessed.
    #[test]
    fn a_marker_naming_an_unknown_state_is_refused() {
        let (_d, s) = store();
        let path = s.running_path("base");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"state":"curator_key_minted_but_renamed","chain":"base","since_unix":1,"pid":1}"#,
        )
        .unwrap();
        assert_eq!(read(&s, "base"), Running::None);
    }

    /// Publishing a second step replaces the first: the marker answers "what now", never "what has
    /// happened".
    #[test]
    fn beginning_a_second_step_replaces_the_first() {
        let (_d, s) = store();
        let mut p = Publisher::new(&s, "base");
        p.begin(QuickSetupState::SafeDeployed);
        p.begin(QuickSetupState::ModuleDeployed);
        match read(&s, "base") {
            Running::Live(m) => assert_eq!(m.state, QuickSetupState::ModuleDeployed),
            other => panic!("expected the later step, got {other:?}"),
        }
    }

    /// The runner publishes before it performs, asserted on the source.
    ///
    /// This proves the call site exists and sits before `perform`, not that a real run reaches it:
    /// `run_quick_setup` needs a signer, a provider and an HTTP client, so there is no hermetic way
    /// to drive it here.
    #[test]
    fn the_runner_publishes_before_it_performs_not_after() {
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/onboard/runner.rs"),
        )
        .expect("the runner's source");

        let begin = src.find("progress.begin(state);").expect(
            "the runner no longer publishes progress at all — a rail queried mid-run is \
                    back to reporting the executing step as `pending`, i.e. not started",
        );
        let perform = src
            .find("perform(signer, reader, http, store, req, state, safe, &mut lines)")
            .expect(
                "the `perform` call this assertion is anchored to has moved; this test is \
                    measuring nothing until it is re-anchored",
            );

        assert!(
            begin < perform,
            "the runner publishes progress AFTER performing the step. Publish-on-complete has \
             the same defect one step narrower: a step taking ninety seconds still reports as \
             not-started for ninety seconds."
        );
    }

    /// A publisher that never began a step must not delete somebody else's marker on the way out.
    #[test]
    fn a_publisher_that_published_nothing_clears_nothing() {
        let (_d, s) = store();
        let m = Marker {
            state: QuickSetupState::SafeDeployed,
            chain: "base".into(),
            since_unix: 1,
            by: ProcessStamp::for_this_process(),
        };
        let path = s.running_path("base");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, m.encode()).unwrap();

        drop(Publisher::new(&s, "base"));

        assert!(
            matches!(read(&s, "base"), Running::Live(_)),
            "a publisher that ran no step deleted another run's marker"
        );
    }
}
