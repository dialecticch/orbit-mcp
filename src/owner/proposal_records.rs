//! Durable proposal identity and recovery across SQLite + mandate-file commits.
//! Reads report evidence; only an explicit approval retry reconciles the journal.
use crate::{
    error::{Error, Result},
    indexer::MandateProposal,
    pipeline::PipelineCtx,
};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(crate) fn scope_for_names(ctx: &PipelineCtx, names: &[String]) -> Value {
    json!(names.iter().map(|name| match ctx.settings.machines.get(name) {
        Some(m) => json!({"safe":name,"chain":m.chain,"chain_id":crate::chain::chain_id_for(&m.chain),"safe_address":m.safe.to_checksum(None),"module":m.module.to_checksum(None)}),
        None => json!({"safe":name,"unavailable":true}),
    }).collect::<Vec<_>>())
}

fn names(p: &MandateProposal) -> Result<Vec<String>> {
    if p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        Ok(crate::policy::global::parse_global(&p.mandate_toml)?
            .mandate
            .safes)
    } else {
        Ok(vec![p.machine.clone()])
    }
}

pub(crate) fn check_scope(ctx: &PipelineCtx, p: &MandateProposal) -> Result<()> {
    if let Some((_, stored)) = ctx.indexer.lock().unwrap().proposal_metadata(&p.id)? {
        let stored: Value = serde_json::from_str(&stored)
            .map_err(|e| Error::Config(format!("proposal scope unreadable: {e}")))?;
        if stored != scope_for_names(ctx, &names(p)?) {
            return Err(Error::Config(
                "proposal_scope_changed: reload and propose against the current Safe identities"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// A limits proposal drafted before its Safe existed recorded that Safe as
/// `unavailable` (nothing configured yet). Once Orbit created it, the recorded
/// scope is brought up to date, when the question is asked, so the signature that
/// follows is checked against the Safe the owner is now shown.
///
/// Only that one transition is accepted, for every name that differs: recorded
/// as `{"safe":name,"unavailable":true}`; the proposal's own signed document
/// binds that name as a Safe not created yet at (chain id, address); the Safe
/// configured under that name now has exactly that chain id and address; and
/// its module is the one this install recorded creating for that Safe. Any
/// other difference leaves the record as it is, and [`check_scope`] keeps
/// refusing. The write is compare-and-set on the recorded scope and on the
/// proposal still pending. Whether the record was replaced.
pub(crate) fn refresh_created_scope(ctx: &PipelineCtx, p: &MandateProposal) -> Result<bool> {
    if p.machine != crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        return Ok(false);
    }
    let Some((_, stored_raw)) = ctx.indexer.lock().unwrap().proposal_metadata(&p.id)? else {
        return Ok(false);
    };
    let Ok(Value::Array(stored)) = serde_json::from_str::<Value>(&stored_raw) else {
        return Ok(false);
    };
    let doc = crate::policy::global::parse_global(&p.mandate_toml)?;
    let Some(bindings) = doc.overlay_scope.as_ref() else {
        return Ok(false);
    };
    let current = scope_for_names(ctx, &doc.mandate.safes);
    let Value::Array(now) = &current else {
        return Ok(false);
    };
    if stored.len() != now.len() || stored == *now {
        return Ok(false);
    }
    let state = ctx.settings.state_dir();
    for (name, (was, is)) in doc.mandate.safes.iter().zip(stored.iter().zip(now)) {
        if was == is {
            continue;
        }
        let created = *was == json!({"safe": name, "unavailable": true})
            && bindings.safes.get(name).is_some_and(|b| {
                b.predicted
                    && ctx.settings.machines.get(name).is_some_and(|m| {
                        crate::chain::chain_id_for(&m.chain) == Some(b.chain_id)
                            && m.safe == b.safe
                            && crate::onboard::quick_setup::module_recorded_for_safe(
                                &state, &m.chain, m.safe, m.module,
                            )
                    })
            });
        if !created {
            return Ok(false);
        }
    }
    ctx.indexer
        .lock()
        .unwrap()
        .refresh_proposal_scope(&p.id, &stored_raw, &current.to_string())
}

fn path(ctx: &PipelineCtx, p: &MandateProposal) -> Result<PathBuf> {
    if p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY {
        Ok(ctx.mandates.global_mandate_path().to_owned())
    } else {
        ctx.mandates
            .mandate_path(&p.machine)
            .ok_or_else(|| Error::UnknownMachine(p.machine.clone()))
    }
}

fn read(path: &std::path::Path) -> Result<Option<String>> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Internal(e.into())),
        Ok(m) if !m.is_file() || m.file_type().is_symlink() => {
            Err(Error::Config("mandate path must be a regular file".into()))
        }
        Ok(_) => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|e| Error::Internal(e.into())),
    }
}

#[derive(Debug, PartialEq)]
enum Observation {
    Before,
    After,
    Conflict,
}
fn observe(actual: Option<&str>, before: Option<&str>, after: &str) -> Observation {
    if actual == Some(after) {
        Observation::After
    } else if actual == before {
        Observation::Before
    } else {
        Observation::Conflict
    }
}

/// The documents the startup version-floor reconciliation
/// (`MandateRegistry::reconcile_global_floor`) raises the floor from: every
/// committed activation, plus every unresolved intent whose write MAY have
/// landed. Left out is only an `activating` intent whose recorded target is
/// `current_target` and still holds exactly the bytes it held when the intent
/// began (those limits never governed).
///
/// This is the file observation [`recover`] makes, not all of `recover`: it
/// doesn't check review or scope. Such an intent may be left out at one boot
/// and counted at the next, once the retry has marked it: the floor only goes
/// up. A recorded target that isn't `current_target` always counts.
///
/// Fails closed: a target that is changed, written, or can't be read counts,
/// as does an `activation_conflict`, and a committed activation counts
/// whatever is on disk.
///
/// Known window: `activate_global` renames the new document into place before
/// it writes the ever-governed marker and the floor. A stop between those
/// steps, then the document deleted or the previous bytes put back before the
/// next boot, leaves the intent out here and the retry returns it to pending.
/// The marker is not moved before the rename: a failed write would then leave
/// a marker for limits that never governed.
pub(crate) fn floor_bodies(
    store: &crate::indexer::IndexerStore,
    machine: &str,
    current_target: &std::path::Path,
) -> Result<Vec<String>> {
    let mut out = store.committed_proposal_bodies(machine)?;
    for a in store.unresolved_activations(machine)? {
        let rolls_back = a.status == "activating"
            && std::path::Path::new(&a.target) == current_target
            && read(current_target).is_ok_and(|actual| {
                observe(actual.as_deref(), a.before.as_deref(), &a.after) == Observation::Before
            });
        if !rolls_back {
            out.push(a.after);
        }
    }
    Ok(out)
}

/// Called after signature verification and last pending/scope check. The journal
/// and 'activating' state commit before the registry's atomic file replacement.
pub(crate) fn begin(
    ctx: &PipelineCtx,
    p: &MandateProposal,
    after: &str,
    terminal: &str,
) -> Result<()> {
    check_scope(ctx, p)?;
    let before = read(&path(ctx, p)?)?;
    ctx.indexer.lock().unwrap().begin_proposal_activation(
        p,
        before.as_deref(),
        after,
        terminal,
        chrono::Utc::now().timestamp(),
        &path(ctx, p)?.to_string_lossy(),
    )
}

/// A definitive registry refusal before replacement must not strand the draft
/// in 'activating'. An uncertain/different file is left for explicit recovery.
pub(crate) fn abort_if_uncommitted(ctx: &PipelineCtx, p: &MandateProposal) -> Result<()> {
    let (before, after, _) = ctx
        .indexer
        .lock()
        .unwrap()
        .proposal_activation(&p.id)?
        .ok_or_else(|| Error::Config("activation journal unavailable".into()))?;
    let actual = read(&path(ctx, p)?)?;
    if observe(actual.as_deref(), before.as_deref(), &after) != Observation::Before {
        return Err(Error::Config("activation_recovery_required".into()));
    }
    ctx.indexer
        .lock()
        .unwrap()
        .resolve_proposal_activation(&p.id, false)
}

/// Explicit retries call this under send_lock. It NEVER writes mandate bytes,
/// verifies no new signature and cannot promote an absent/different artifact.
pub(crate) fn recover(ctx: &PipelineCtx, p: &MandateProposal) -> Result<()> {
    if p.status != "activating" {
        return Ok(());
    }
    if ctx
        .indexer
        .lock()
        .unwrap()
        .proposal_activation_review(&p.id)?
        != p.mandate_toml
    {
        ctx.indexer
            .lock()
            .unwrap()
            .conflict_proposal_activation(&p.id)?;
        return Err(Error::Config("activation_review_changed".into()));
    }
    if let Err(e) = check_scope(ctx, p) {
        if e.to_string().contains("proposal_scope_changed:") {
            ctx.indexer
                .lock()
                .unwrap()
                .conflict_proposal_activation(&p.id)?;
        }
        return Err(e);
    }
    let target = ctx
        .indexer
        .lock()
        .unwrap()
        .proposal_activation_target(&p.id)?;
    if path(ctx, p)?.to_string_lossy() != target {
        ctx.indexer
            .lock()
            .unwrap()
            .conflict_proposal_activation(&p.id)?;
        return Err(Error::Config("activation_target_changed".into()));
    }
    let (before, after, _) = ctx
        .indexer
        .lock()
        .unwrap()
        .proposal_activation(&p.id)?
        .ok_or_else(|| Error::Config("activation journal unavailable".into()))?;
    let actual = read(&path(ctx, p)?)?;
    match observe(actual.as_deref(), before.as_deref(), &after) {
        Observation::After => finish(ctx, p),
        Observation::Before => ctx
            .indexer
            .lock()
            .unwrap()
            .resolve_proposal_activation(&p.id, false),
        Observation::Conflict => {
            ctx.indexer
                .lock()
                .unwrap()
                .conflict_proposal_activation(&p.id)?;
            Err(Error::Config("activation_conflict: policy differs from both reviewed activation and prior state; no policy was overwritten. Propose a fresh revision against the current policy.".into()))
        }
    }
}

/// Flush the registry directory before recording completed activation. On any
/// failure the durable activating record remains recoverable, never swallowed.
pub(crate) fn finish(ctx: &PipelineCtx, p: &MandateProposal) -> Result<()> {
    let target = path(ctx, p)?;
    if ctx
        .indexer
        .lock()
        .unwrap()
        .proposal_activation_target(&p.id)?
        != target.to_string_lossy()
    {
        return Err(Error::Config("activation_target_changed".into()));
    }
    if let Some(parent) = target.parent() {
        std::fs::File::open(parent)
            .and_then(|f| f.sync_all())
            .map_err(|e| Error::Internal(e.into()))?;
    }
    let current = ctx
        .indexer
        .lock()
        .unwrap()
        .get_proposal(&p.id)?
        .ok_or_else(|| Error::Config("activation record missing".into()))?;
    let (_, after, _) = ctx
        .indexer
        .lock()
        .unwrap()
        .proposal_activation(&p.id)?
        .ok_or_else(|| Error::Config("activation journal missing".into()))?;
    if current.status != "activating"
        || current.mandate_toml != p.mandate_toml
        || ctx
            .indexer
            .lock()
            .unwrap()
            .proposal_activation_review(&p.id)?
            != p.mandate_toml
        || read(&target)?.as_deref() != Some(after.as_str())
    {
        return Err(Error::Config("activation_commit_unverified".into()));
    }
    ctx.indexer
        .lock()
        .unwrap()
        .resolve_proposal_activation(&p.id, true)
}

pub(crate) fn enrich(ctx: &PipelineCtx, p: &MandateProposal, value: &mut Value) -> Result<()> {
    let review: Value =
        serde_json::from_str(&p.diff_json).map_err(|e| Error::Internal(e.into()))?;
    if let Some(change) = review.get("change_review") {
        if change["mandate_keccak"]
            != json!(format!(
                "{:?}",
                super::activation::mandate_hash(&p.mandate_toml)
            ))
        {
            return Err(Error::Config("proposal review binding changed".into()));
        }
        value["change_review"] = change.clone();
    }
    let metadata = ctx.indexer.lock().unwrap().proposal_metadata(&p.id)?;
    value["origin"] = metadata
        .as_ref()
        .map(|m| m.0.as_str())
        .unwrap_or("unknown_legacy")
        .into();
    value["scope"] = match metadata {
        Some((_, s)) => serde_json::from_str(&s).map_err(|e| Error::Internal(e.into()))?,
        None => Value::Null,
    };
    value["scope_current"] = scope_for_names(ctx, &names(p)?);
    value["scope_matches"] = match value.get("scope") {
        Some(s) if !s.is_null() => json!(s == &value["scope_current"]),
        _ => Value::Null,
    };
    if p.status == "pending" && p.expires_unix < chrono::Utc::now().timestamp() {
        value["status"] = "expired".into();
    }
    value["activation"] = if p.status == "activating" {
        let saved_target = ctx
            .indexer
            .lock()
            .unwrap()
            .proposal_activation_target(&p.id)?;
        let (before, after, _) = ctx
            .indexer
            .lock()
            .unwrap()
            .proposal_activation(&p.id)?
            .ok_or_else(|| Error::Config("activation journal unavailable".into()))?;
        if ctx
            .indexer
            .lock()
            .unwrap()
            .proposal_activation_review(&p.id)?
            != p.mandate_toml
        {
            json!({"state":"review_changed","retry_required":true})
        } else if saved_target != path(ctx, p)?.to_string_lossy() {
            json!({"state":"target_changed","retry_required":true})
        } else if value["scope_matches"] == false {
            json!({"state":"scope_changed","retry_required":true})
        } else {
            let actual = read(&path(ctx, p)?)?;
            json!({"state":match observe(actual.as_deref(),before.as_deref(),&after) {
            Observation::After=>"committed_record_pending",Observation::Before=>"not_committed",Observation::Conflict=>"conflict"
        },"retry_required":true})
        }
    } else {
        json!({"state":p.status,"retry_required":false})
    };
    // Historical/expired/uncertain records are inspectable, not new sign prompts.
    if value["status"] != "pending" {
        value.as_object_mut().unwrap().remove("message_to_sign");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::IndexerStore;
    fn proposal() -> MandateProposal {
        MandateProposal {
            id: "p".into(),
            machine: "s".into(),
            mandate_toml: "review".into(),
            diff_json: "{}".into(),
            created_unix: 1,
            expires_unix: 100,
            status: "pending".into(),
        }
    }
    #[test]
    fn exact_observation_does_not_infer_success_from_missing_or_changed_policy() {
        assert_eq!(observe(None, None, "after"), Observation::Before);
        assert_eq!(
            observe(None, Some("before"), "after"),
            Observation::Conflict
        );
        assert_eq!(
            observe(Some("same version different body"), Some("before"), "after"),
            Observation::Conflict
        );
        assert_eq!(observe(Some("after"), None, "after"), Observation::After);
    }
    #[test]
    fn journal_restart_retry_terminal_and_supersession_are_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("index.sqlite");
        let p = proposal();
        {
            let store = IndexerStore::open(&db).unwrap();
            store
                .insert_scoped_proposal(&p, "owner_console", "[]")
                .unwrap();
            store
                .begin_proposal_activation(&p, None, "after", "approved", 5, "/test/policy")
                .unwrap();
            assert_eq!(store.activated_proposal_bodies("s").unwrap(), vec!["after"]);
            assert_eq!(
                store.reject_proposal("p", 6).unwrap().as_deref(),
                Some("activating")
            );
            let mut next = p.clone();
            next.id = "next".into();
            assert!(
                store
                    .insert_scoped_proposal(&next, "agent_mcp", "[]")
                    .is_err()
            );
            assert!(store.get_proposal("next").unwrap().is_none());
        }
        let store = IndexerStore::open(&db).unwrap();
        assert_eq!(
            store.proposal_metadata("p").unwrap().unwrap().0,
            "owner_console"
        );
        store.resolve_proposal_activation("p", false).unwrap();
        assert!(store.proposal_activation("p").unwrap().is_none());
        store
            .begin_proposal_activation(&p, None, "after", "approved", 7, "/test/policy")
            .unwrap();
        store.resolve_proposal_activation("p", true).unwrap();
        assert_eq!(store.get_proposal("p").unwrap().unwrap().status, "approved");
        assert!(
            store
                .begin_proposal_activation(&p, None, "after", "approved", 8, "/test/policy")
                .is_err()
        );
        assert!(store.resolve_proposal_activation("missing", true).is_err());
        assert_eq!(
            store.reject_proposal("p", 9).unwrap().as_deref(),
            Some("approved")
        );
    }
    #[test]
    fn expired_and_rejected_proposals_cannot_begin_activation() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("index.sqlite")).unwrap();
        let p = proposal();
        store.insert_proposal(&p).unwrap();
        assert!(
            store
                .begin_proposal_activation(&p, None, "a", "activated", 101, "/test/policy")
                .is_err()
        );
        assert!(store.proposal_activation("p").unwrap().is_none());
        store.reject_proposal("p", 4).unwrap();
        assert!(
            store
                .begin_proposal_activation(&p, None, "a", "activated", 5, "/test/policy")
                .is_err()
        );
    }

    #[test]
    fn terminal_commit_checks_review_and_rolls_back_if_history_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        let store = IndexerStore::open(&path).unwrap();
        let p = proposal();
        store.insert_proposal(&p).unwrap();
        store
            .begin_proposal_activation(&p, None, "after", "approved", 4, "/test/policy")
            .unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other
            .execute(
                "UPDATE mandate_proposals SET mandate_toml='changed' WHERE id='p'",
                [],
            )
            .unwrap();
        assert!(store.resolve_proposal_activation("p", true).is_err());
        assert_eq!(
            store.get_proposal("p").unwrap().unwrap().status,
            "activating"
        );
        other
            .execute(
                "UPDATE mandate_proposals SET mandate_toml='review' WHERE id='p'",
                [],
            )
            .unwrap();
        other.execute("DROP TABLE events", []).unwrap();
        assert!(store.resolve_proposal_activation("p", true).is_err());
        assert_eq!(
            store.get_proposal("p").unwrap().unwrap().status,
            "activating"
        );
        assert!(store.proposal_activation("p").unwrap().is_some());
    }

    #[tokio::test]
    async fn finish_flushes_exact_file_and_atomically_records_history() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let ctx = svc.pipeline();
        let mut p = proposal();
        p.machine = "demo".into();
        p.expires_unix = chrono::Utc::now().timestamp() + 100;
        ctx.indexer
            .lock()
            .unwrap()
            .insert_scoped_proposal(
                &p,
                "agent_mcp",
                &scope_for_names(&ctx, &["demo".into()]).to_string(),
            )
            .unwrap();
        begin(&ctx, &p, "after", "approved").unwrap();
        assert!(finish(&ctx, &p).is_err(), "missing file cannot commit");
        crate::perms::write_private(&path(&ctx, &p).unwrap(), b"after").unwrap();
        finish(&ctx, &p).unwrap();
        assert_eq!(
            ctx.indexer
                .lock()
                .unwrap()
                .get_proposal(&p.id)
                .unwrap()
                .unwrap()
                .status,
            "approved"
        );
        assert_eq!(
            ctx.indexer
                .lock()
                .unwrap()
                .events_between("demo", 0, 1, 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn scoped_activation_refusal_recovery_and_changed_destination() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = svc.pipeline();
        let mut p = proposal();
        p.machine = "demo".into();
        p.expires_unix = chrono::Utc::now().timestamp() + 100;
        let scope = scope_for_names(&ctx, &["demo".into()]);
        ctx.indexer
            .lock()
            .unwrap()
            .insert_scoped_proposal(&p, "agent_mcp", &scope.to_string())
            .unwrap();
        begin(&ctx, &p, "after", "approved").unwrap();
        abort_if_uncommitted(&ctx, &p).unwrap();
        assert_eq!(
            ctx.indexer
                .lock()
                .unwrap()
                .get_proposal(&p.id)
                .unwrap()
                .unwrap()
                .status,
            "pending"
        );
        begin(&ctx, &p, "after", "approved").unwrap();
        ctx.settings.machines.get_mut("demo").unwrap().safe =
            alloy::primitives::Address::repeat_byte(8);
        assert!(
            check_scope(&ctx, &p)
                .unwrap_err()
                .to_string()
                .contains("scope_changed")
        );
        let current = ctx
            .indexer
            .lock()
            .unwrap()
            .get_proposal(&p.id)
            .unwrap()
            .unwrap();
        assert!(
            recover(&ctx, &current)
                .unwrap_err()
                .to_string()
                .contains("scope_changed")
        );
        assert_eq!(
            ctx.indexer
                .lock()
                .unwrap()
                .get_proposal(&p.id)
                .unwrap()
                .unwrap()
                .status,
            "activation_conflict"
        );
        // Unknown/failed history does not permanently block a new owner review.
        let mut next = p.clone();
        next.id = "new".into();
        ctx.indexer
            .lock()
            .unwrap()
            .insert_scoped_proposal(
                &next,
                "owner_console",
                &scope_for_names(&ctx, &["demo".into()]).to_string(),
            )
            .unwrap();
    }

    /// The floor counts every committed
    /// activation and every intent whose write may have landed, and leaves
    /// out only an `activating` intent whose target still shows the bytes
    /// it held at `begin` (the one the retry returns to pending).
    #[test]
    fn floor_bodies_leave_out_only_an_intent_the_retry_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("index.sqlite")).unwrap();
        let target = dir.path().join("global.toml");
        let t = target.to_string_lossy().to_string();
        let mut p = proposal();
        p.expires_unix = i64::MAX;
        store.insert_proposal(&p).unwrap();
        store
            .begin_proposal_activation(&p, None, "after", "activated", 5, &t)
            .unwrap();
        // Crash right after `begin`: nothing written.
        assert!(floor_bodies(&store, "s", &target).unwrap().is_empty());
        // The raw history still reports the intent (the setup approval's
        // "maybe governed" while unresolved).
        assert_eq!(store.activated_proposal_bodies("s").unwrap(), vec!["after"]);
        // Written: counts.
        std::fs::write(&target, "after").unwrap();
        assert_eq!(floor_bodies(&store, "s", &target).unwrap(), vec!["after"]);
        // Neither before nor after (changed by hand): counts.
        std::fs::write(&target, "something else").unwrap();
        assert_eq!(floor_bodies(&store, "s", &target).unwrap(), vec!["after"]);
        // Can't be read: counts (fail closed).
        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert_eq!(floor_bodies(&store, "s", &target).unwrap(), vec!["after"]);
        std::fs::remove_dir(&target).unwrap();
        // Recorded for another path (the state directory moved): counts.
        let elsewhere = dir.path().join("moved").join("global.toml");
        assert_eq!(
            floor_bodies(&store, "s", &elsewhere).unwrap(),
            vec!["after"]
        );
        // The retry rolled it back: nothing left to count.
        store.resolve_proposal_activation("p", false).unwrap();
        assert!(floor_bodies(&store, "s", &target).unwrap().is_empty());

        // A revision over existing limits: the target still shows the
        // previous bytes, so the intent is left out (the previous document
        // keeps the floor on its own).
        std::fs::write(&target, "before").unwrap();
        store
            .begin_proposal_activation(&p, Some("before"), "after", "activated", 6, &t)
            .unwrap();
        assert!(floor_bodies(&store, "s", &target).unwrap().is_empty());
        // An unresolved conflict always counts.
        store.conflict_proposal_activation("p").unwrap();
        assert_eq!(floor_bodies(&store, "s", &target).unwrap(), vec!["after"]);

        // Committed, then the document lost: still counts.
        let mut q = proposal();
        q.id = "q".into();
        q.expires_unix = i64::MAX;
        store.insert_proposal(&q).unwrap();
        std::fs::remove_file(&target).unwrap();
        store
            .begin_proposal_activation(&q, None, "after-q", "activated", 7, &t)
            .unwrap();
        std::fs::write(&target, "after-q").unwrap();
        store.resolve_proposal_activation("q", true).unwrap();
        std::fs::remove_file(&target).unwrap();
        let mut got = floor_bodies(&store, "s", &target).unwrap();
        got.sort();
        assert_eq!(got, vec!["after", "review"]);
    }

    /// A crash right after
    /// `begin` on a first setup raises no version floor, so the install
    /// still reads as never governed. Limits that did activate and were
    /// then lost still raise it.
    #[tokio::test]
    async fn a_crash_right_after_begin_raises_no_floor_but_lost_limits_do() {
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let ctx = svc.pipeline();
        let key = crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY;
        let body = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"demo\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n";
        let mut p = proposal();
        p.machine = key.into();
        p.mandate_toml = body.into();
        p.expires_unix = i64::MAX;
        let target = ctx.mandates.global_mandate_path().to_owned();
        let t = target.to_string_lossy().to_string();
        let store = || ctx.indexer.lock().unwrap();
        store().insert_proposal(&p).unwrap();
        assert!(crate::policy::ever_governed::never_governed(&ctx.mandates));
        store()
            .begin_proposal_activation(&p, None, body, "activated", 5, &t)
            .unwrap();
        // The boot reconciliation, as `tools::mod` runs it.
        ctx.mandates
            .reconcile_global_floor(&floor_bodies(&store(), key, &target).unwrap());
        assert_eq!(ctx.mandates.global_version_floor(), None);
        assert!(
            crate::policy::ever_governed::never_governed(&ctx.mandates),
            "an intent never written must not read as limits that governed"
        );
        store().resolve_proposal_activation(&p.id, false).unwrap();

        // The real case: activated, then the document lost before any
        // floor was recorded. Still governed.
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        store()
            .begin_proposal_activation(&p, None, body, "activated", 6, &t)
            .unwrap();
        crate::perms::write_private(&target, body.as_bytes()).unwrap();
        store().resolve_proposal_activation(&p.id, true).unwrap();
        std::fs::remove_file(&target).unwrap();
        assert!(crate::policy::ever_governed::never_governed(&ctx.mandates));
        ctx.mandates
            .reconcile_global_floor(&floor_bodies(&store(), key, &target).unwrap());
        assert_eq!(ctx.mandates.global_version_floor(), Some(1));
        assert!(!crate::policy::ever_governed::never_governed(&ctx.mandates));
    }
}
