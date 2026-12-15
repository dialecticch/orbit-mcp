//! The agent's `self_update` moves Orbit forward on its own: the newest
//! release, or a chosen release newer than the running one, both
//! floored at the running version. Going back (an older or equal release, or
//! a rollback) runs only with the owner's yes given in chat; anything that is
//! not a release name is refused before any script runs.

use super::{SelfUpdateArgs, self_update_answer, self_update_plan};

fn args(tag: Option<&str>, rollback: Option<bool>) -> SelfUpdateArgs {
    SelfUpdateArgs {
        tag: tag.map(str::to_owned),
        rollback,
        confirm: None,
        signature: None,
        signer_address: None,
    }
}

#[cfg(feature = "write")]
fn signed(
    tag: Option<&str>,
    rollback: Option<bool>,
    reference: &str,
    signature: Option<&str>,
) -> SelfUpdateArgs {
    SelfUpdateArgs {
        confirm: Some(reference.to_owned()),
        signature: signature.map(str::to_owned),
        ..args(tag, rollback)
    }
}

fn running() -> crate::update_policy::ReleaseVersion {
    crate::update_policy::ReleaseVersion::running()
}

/// A release strictly newer than the running one (the next rc when running
/// an rc, so the rc-before-stable order is exercised too).
fn newer_tag() -> String {
    let mut v = running();
    match v.rc.as_mut() {
        Some(rc) => *rc += 1,
        None => v.patch += 1,
    }
    format!("v{v}")
}

fn equal_tag() -> String {
    format!("v{}", running())
}

fn code(e: &rmcp::ErrorData) -> Option<String> {
    e.data
        .as_ref()
        .and_then(|d| d.get("code"))
        .and_then(|c| c.as_str())
        .map(str::to_owned)
}

#[test]
fn the_agent_may_update_to_the_newest_release_floored_at_the_running_version() {
    let argv = self_update_plan(&args(None, None)).unwrap();
    assert_eq!(
        argv,
        vec![
            "--floor".to_string(),
            crate::update_policy::RUNNING_VERSION.to_string()
        ]
    );
    assert_eq!(self_update_plan(&args(None, Some(false))).unwrap(), argv);
}

#[test]
fn a_newer_chosen_release_from_the_agent_runs_floored() {
    let stable = {
        let r = running();
        format!("v{}.{}.{}", r.major, r.minor, r.patch)
    };
    let mut newer = vec![newer_tag(), "v99.0.0".to_string()];
    // The stable release of the running rc is newer than the rc.
    if running().rc.is_some() {
        newer.push(stable);
    }
    for tag in newer {
        assert_eq!(
            self_update_plan(&args(Some(&tag), None)).unwrap(),
            vec![
                "--tag".to_string(),
                tag.clone(),
                "--floor".to_string(),
                crate::update_policy::RUNNING_VERSION.to_string()
            ],
            "{tag}"
        );
    }
}

#[test]
fn an_older_or_equal_chosen_release_from_the_agent_needs_the_owner() {
    for tag in [equal_tag(), "v0.0.1".to_string(), "v0.1.2".to_string()] {
        let err = self_update_plan(&args(Some(&tag), None)).unwrap_err();
        assert_eq!(code(&err).as_deref(), Some("owner_step_required"), "{tag}");
        assert!(
            err.message.contains("needs the owner's yes"),
            "{}",
            err.message
        );
        assert!(!err.message.contains("owner page"), "{}", err.message);
    }
}

#[test]
fn a_traversal_or_malformed_tag_is_not_a_release_name() {
    for tag in [
        "../../../../evil/repo/releases/download/v1",
        "v1.0.0/../../../evil/repo",
        "v1.0.0?x=1",
        "v1.0.0#x",
        "v1.0.0 ",
        "v1.0.0\n",
        "%2e%2e/v1.0.0",
        "1.0.0",
        "v1.0",
        "v1.0.0-beta.1",
        "v\u{0663}.0.0",
    ] {
        let err = self_update_plan(&args(Some(tag), None)).unwrap_err();
        assert_eq!(
            code(&err).as_deref(),
            Some("invalid_release_name"),
            "{tag:?}"
        );
        assert!(!err.message.contains(tag.trim()), "the input is not echoed");
    }
}

#[test]
fn a_tag_and_a_rollback_together_are_refused() {
    let err = self_update_plan(&args(Some("v1.0.0"), Some(true))).unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("conflicting_request"));
}

#[cfg(unix)]
#[test]
fn a_newest_release_below_the_floor_is_answered_with_the_owner_step() {
    use std::os::unix::process::ExitStatusExt;
    let err = self_update_answer(Ok(std::process::ExitStatus::from_raw(
        crate::update_policy::DOWNGRADE_EXIT << 8,
    )))
    .unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("owner_step_required"));
    assert!(
        err.message.contains("nothing was changed"),
        "{}",
        err.message
    );
}

#[test]
fn a_second_update_while_one_runs_is_refused_plainly() {
    let err = self_update_answer(Err(std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        crate::update_policy::ALREADY_RUNNING,
    )))
    .unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("update_running"));
}

/// The agent's refused attempts leave an audit row each, naming the
/// agent, what it asked for, and why it was refused. (Only refusals: an
/// allowed call would run the real updater.)
#[cfg(feature = "write")]
#[tokio::test]
async fn the_agents_refused_attempts_are_audited() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::owner_chat_steps_tests::signed_service(dir.path()).await;
    // Going back first asks the owner (an answer, not an error);
    // nothing runs either way.
    for (tag, rollback) in [(Some("v0.1.2"), None), (None, Some(true))] {
        let answer = svc
            .self_update_with(args(tag, rollback), never_runs)
            .await
            .unwrap();
        assert_eq!(body(&answer)["status"], "needs_owner_signature");
    }
    assert!(
        svc.self_update_with(
            args(Some("../../../../evil/repo/releases/download/v1"), None),
            never_runs
        )
        .await
        .is_err()
    );
    let rows: Vec<serde_json::Value> = std::fs::read_to_string(dir.path().join("audit.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|r: &serde_json::Value| r["tool"] == "self_update")
        .collect();
    let seen: Vec<(String, String, String, String)> = rows
        .iter()
        .map(|r| {
            let p: serde_json::Value =
                serde_json::from_str(r["params_json"].as_str().unwrap()).unwrap();
            (
                p["by"].as_str().unwrap().to_owned(),
                p["requested"].as_str().unwrap().to_owned(),
                p["outcome"].as_str().unwrap().to_owned(),
                p["code"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let row = |r: &str, c: &str| ("agent".into(), r.into(), "refused".into(), c.into());
    assert_eq!(
        seen,
        vec![
            row("v0.1.2", "needs_owner_signature"),
            row("rollback", "needs_owner_signature"),
            row("not a release name", "invalid_release_name"),
        ]
    );
    assert!(rows.iter().all(|r| r["outcome"] == "refused"));
}

/// An attempt that gets as far as the run is audited as
/// started BEFORE it runs, then with its outcome. The run is injected,
/// so this test can never reach the real updater.
#[cfg(all(feature = "write", unix))]
#[tokio::test]
async fn a_run_is_audited_as_started_before_it_runs() {
    use std::os::unix::process::ExitStatusExt;
    fn installed(argv: &[String]) -> std::io::Result<std::process::ExitStatus> {
        // The newest release, floored at the running version.
        assert_eq!(argv[0], "--floor");
        Ok(std::process::ExitStatus::from_raw(0))
    }
    fn locked(_: &[String]) -> std::io::Result<std::process::ExitStatus> {
        Ok(std::process::ExitStatus::from_raw(
            crate::update_policy::LOCKED_EXIT << 8,
        ))
    }
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    svc.self_update_with(args(None, None), installed)
        .await
        .unwrap();
    let err = svc
        .self_update_with(args(None, None), locked)
        .await
        .unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("update_running"));
    let rows: Vec<serde_json::Value> = std::fs::read_to_string(dir.path().join("audit.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|r: &serde_json::Value| r["tool"] == "self_update")
        .collect();
    let outcomes: Vec<&str> = rows
        .iter()
        .map(|r| r["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["update_started", "executed", "update_started", "refused"]
    );
    let p: serde_json::Value =
        serde_json::from_str(rows[0]["params_json"].as_str().unwrap()).unwrap();
    assert_eq!(p["by"], "agent");
    assert_eq!(p["requested"], "latest");
    assert_eq!(rows[3]["error"], "update_running");
}

#[cfg(unix)]
#[test]
fn the_script_lock_answers_as_update_running() {
    use std::os::unix::process::ExitStatusExt;
    let err = self_update_answer(Ok(std::process::ExitStatus::from_raw(
        crate::update_policy::LOCKED_EXIT << 8,
    )))
    .unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("update_running"));
}

#[cfg(feature = "write")]
fn never_runs(argv: &[String]) -> std::io::Result<std::process::ExitStatus> {
    panic!("the updater must not run here: {argv:?}");
}

#[cfg(feature = "write")]
fn body(r: &rmcp::model::CallToolResult) -> serde_json::Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

#[cfg(feature = "write")]
fn audit_rows(dir: &std::path::Path) -> Vec<(String, String, String, Option<String>)> {
    std::fs::read_to_string(dir.join("audit.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|r| r["tool"] == "self_update")
        .map(|r| {
            let p: serde_json::Value =
                serde_json::from_str(r["params_json"].as_str().unwrap()).unwrap();
            (
                p["by"].as_str().unwrap().to_owned(),
                p["requested"].as_str().unwrap().to_owned(),
                p["outcome"].as_str().unwrap().to_owned(),
                p["code"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

/// A newer chosen release from the agent runs straight away, through
/// the same runner, floored, and audited like "newest".
#[cfg(all(feature = "write", unix))]
#[tokio::test]
async fn a_newer_tag_from_the_agent_runs_through_the_same_path() {
    use std::os::unix::process::ExitStatusExt;
    fn installed(argv: &[String]) -> std::io::Result<std::process::ExitStatus> {
        assert_eq!(
            argv,
            [
                "--tag".to_string(),
                newer_tag(),
                "--floor".to_string(),
                crate::update_policy::RUNNING_VERSION.to_string()
            ]
        );
        // The same checked arguments the real updater gets.
        assert_eq!(
            crate::update_policy::checked_script_args(argv).unwrap(),
            argv
        );
        Ok(std::process::ExitStatus::from_raw(0))
    }
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let answer = svc
        .self_update_with(args(Some(&newer_tag()), None), installed)
        .await
        .unwrap();
    assert_eq!(body(&answer)["status"], "ok");
    // A confirmation passed along with a forward request changes nothing.
    svc.self_update_with(signed(Some(&newer_tag()), None, "x", None), installed)
        .await
        .unwrap();
    let rows = audit_rows(dir.path());
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r.0 == "agent" && r.1 == newer_tag()));
    assert_eq!(rows[0].2, "started");
    assert_eq!(rows[1].2, "installed");
}

/// An installed binary newer than the chosen release (exit 3 of the
/// floored run) is answered about that release, not about "newest".
#[cfg(unix)]
#[test]
fn a_chosen_release_below_the_installed_floor_says_so() {
    use std::os::unix::process::ExitStatusExt;
    let err = super::self_update_answer_for(
        Ok(std::process::ExitStatus::from_raw(
            crate::update_policy::DOWNGRADE_EXIT << 8,
        )),
        true,
    )
    .unwrap_err();
    assert_eq!(err.message, crate::update_policy::TAG_NOT_NEWER_INSTALLED);
}

/// Going back is class A. Without an answer it returns the signing
/// link and a one-time reference, and runs nothing.
#[cfg(feature = "write")]
#[tokio::test]
async fn going_back_without_a_signature_asks_the_owner_to_sign() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::owner_chat_steps_tests::signed_service(dir.path()).await;
    for (tag, rollback) in [
        (Some(equal_tag()), None),
        (Some("v0.0.1".to_string()), None),
        (None, Some(true)),
    ] {
        let answer = svc
            .self_update_with(args(tag.as_deref(), rollback), never_runs)
            .await
            .unwrap();
        let b = body(&answer);
        assert_eq!(b["status"], "needs_owner_signature", "{tag:?}");
        assert_eq!(b["changed"], false);
        assert_eq!(b["confirm"].as_str().unwrap().len(), 64);
        let message = b["message_to_sign"].as_str().unwrap();
        assert!(
            message.contains(crate::update_policy::RUNNING_VERSION),
            "{message}"
        );
        assert!(message.contains("Step: orbit-version-back"), "{message}");
        assert!(message.contains("Safe: north"), "{message}");
        assert!(
            b["signing_link"]
                .as_str()
                .unwrap()
                .contains("#v=1&kind=message&text=")
        );
        assert!(!b["owner_sentence"].as_str().unwrap().contains("owner page"));
    }
    assert!(audit_rows(dir.path()).iter().all(|r| r.0 == "agent"
        && r.2 == "refused"
        && r.3.as_deref() == Some("needs_owner_signature")));
}

/// The reference alone, a stranger's signature, a replayed one, an
/// expired question and a different request are all refused, audited, and
/// the updater never runs; the owner's signature runs it as the owner's
/// request (no floor), audited as `owner_signature`.
#[cfg(all(feature = "write", unix))]
#[tokio::test]
async fn going_back_runs_only_on_the_owners_signature() {
    use super::owner_chat_steps_tests::{north_binding, owner, sign, signed_service, stranger};
    use std::os::unix::process::ExitStatusExt;
    fn back(argv: &[String]) -> std::io::Result<std::process::ExitStatus> {
        assert_eq!(argv, ["--tag".to_string(), "v0.0.1".to_string()]);
        Ok(std::process::ExitStatus::from_raw(0))
    }
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let asked = body(
        &svc.self_update_with(args(Some("v0.0.1"), None), never_runs)
            .await
            .unwrap(),
    );
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    let message = asked["message_to_sign"].as_str().unwrap().to_owned();
    let refused = |e: rmcp::ErrorData| code(&e).unwrap();

    // The reference alone.
    let e = svc
        .self_update_with(signed(Some("v0.0.1"), None, &reference, None), never_runs)
        .await
        .unwrap_err();
    assert_eq!(refused(e), "owner_signature_required");
    // A wallet that doesn't control the Safe.
    let theirs = sign(&stranger(), &message).await;
    let e = svc
        .self_update_with(
            signed(Some("v0.0.1"), None, &reference, Some(&theirs)),
            never_runs,
        )
        .await
        .unwrap_err();
    assert_eq!(refused(e), "owner_signature_invalid");
    // The owner's signature, for a different request than the one asked.
    let mine = sign(&owner(), &message).await;
    let e = svc
        .self_update_with(
            signed(Some("v0.0.2"), None, &reference, Some(&mine)),
            never_runs,
        )
        .await
        .unwrap_err();
    assert_eq!(refused(e), "confirmation_changed");
    // The owner's signature over the staged message: runs, once.
    let done = svc
        .self_update_with(signed(Some("v0.0.1"), None, &reference, Some(&mine)), back)
        .await
        .unwrap();
    assert_eq!(body(&done)["status"], "ok");
    // Replayed.
    let e = svc
        .self_update_with(
            signed(Some("v0.0.1"), None, &reference, Some(&mine)),
            never_runs,
        )
        .await
        .unwrap_err();
    assert_eq!(refused(e), "confirmation_unknown");
    // Expired: staged more than an hour ago for exactly this request.
    let request = crate::update_policy::UpdateRequest::from_inputs(Some("v0.0.1"), false).unwrap();
    let old = crate::chat_confirm::stage(
        dir.path(),
        crate::chat_confirm::Step::OrbitVersionBack,
        north_binding(request.owner_yes_binding()),
        chrono::Utc::now().timestamp() - crate::chat_confirm::TTL_S - 1,
    )
    .unwrap();
    let e = svc
        .self_update_with(
            signed(Some("v0.0.1"), None, &old.reference, Some(&mine)),
            never_runs,
        )
        .await
        .unwrap_err();
    assert_eq!(refused(e), "confirmation_expired");

    let rows = audit_rows(dir.path());
    let codes: Vec<Option<&str>> = rows
        .iter()
        .filter(|r| r.0 == "agent")
        .map(|r| r.3.as_deref())
        .collect();
    assert_eq!(
        codes,
        [
            Some("needs_owner_signature"),
            Some("owner_signature_required"),
            Some("owner_signature_invalid"),
            Some("confirmation_changed"),
            Some("confirmation_unknown"),
            Some("confirmation_expired"),
        ]
    );
    let by_owner: Vec<(&str, &str)> = rows
        .iter()
        .filter(|r| r.0 == "owner_signature")
        .map(|r| (r.1.as_str(), r.2.as_str()))
        .collect();
    assert_eq!(by_owner, [("v0.0.1", "started"), ("v0.0.1", "installed")]);
}

/// The read-only build verifies no owner signatures: going back from the
/// agent stays refused there.
#[cfg(not(feature = "write"))]
#[test]
fn the_read_only_build_never_goes_back_for_the_agent() {
    let err = self_update_plan(&args(None, Some(true))).unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("owner_step_required"));
}

/// The Orbit version is host-wide, so going back needs one
/// wallet that controls EVERY configured Safe. Different owners: refused
/// up front, with the terminal and the owner page named.
#[cfg(feature = "write")]
#[tokio::test]
async fn going_back_with_safes_of_different_owners_is_refused() {
    use super::owner_chat_steps_tests::{NORTH, owner, signed_service_with, stranger};
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service_with(
        dir.path(),
        &[
            ("north", NORTH, vec![owner().address()]),
            ("south", SOUTH, vec![stranger().address()]),
        ],
    )
    .await;
    let e = svc
        .self_update_with(args(Some("v0.0.1"), None), never_runs)
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("no_common_owner"));
    assert!(e.message.contains("orbit-mcp self-update"), "{}", e.message);
    assert!(e.message.contains("owner page"), "{}", e.message);
}

#[cfg(feature = "write")]
const SOUTH: alloy::primitives::Address = alloy::primitives::Address::repeat_byte(0xb2);

/// One wallet that controls both Safes: it runs; the message names both.
#[cfg(all(feature = "write", unix))]
#[tokio::test]
async fn going_back_runs_when_one_wallet_controls_every_safe() {
    use super::owner_chat_steps_tests::{NORTH, owner, sign, signed_service_with};
    use std::os::unix::process::ExitStatusExt;
    fn back(argv: &[String]) -> std::io::Result<std::process::ExitStatus> {
        assert_eq!(argv, ["--rollback".to_string()]);
        Ok(std::process::ExitStatus::from_raw(0))
    }
    let dir = tempfile::tempdir().unwrap();
    let both = vec![owner().address()];
    let svc = signed_service_with(
        dir.path(),
        &[("north", NORTH, both.clone()), ("south", SOUTH, both)],
    )
    .await;
    let asked = body(
        &svc.self_update_with(args(None, Some(true)), never_runs)
            .await
            .unwrap(),
    );
    let message = asked["message_to_sign"].as_str().unwrap().to_owned();
    assert!(
        message.contains("north (") && message.contains("south ("),
        "{message}"
    );
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    let mine = sign(&owner(), &message).await;
    let done = svc
        .self_update_with(signed(None, Some(true), &reference, Some(&mine)), back)
        .await
        .unwrap();
    assert_eq!(body(&done)["status"], "ok");
}

/// The Safe list is bound into the signed message: a Safe removed between
/// the question and the answer refuses.
#[cfg(feature = "write")]
#[tokio::test]
async fn going_back_after_the_safe_list_changed_is_refused() {
    use super::owner_chat_steps_tests::{NORTH, owner, sign, signed_service_with};
    let dir = tempfile::tempdir().unwrap();
    let both = vec![owner().address()];
    let before = signed_service_with(
        dir.path(),
        &[
            ("north", NORTH, both.clone()),
            ("south", SOUTH, both.clone()),
        ],
    )
    .await;
    let asked = body(
        &before
            .self_update_with(args(Some("v0.0.1"), None), never_runs)
            .await
            .unwrap(),
    );
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    let mine = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let after = signed_service_with(dir.path(), &[("north", NORTH, both)]).await;
    let e = after
        .self_update_with(
            signed(Some("v0.0.1"), None, &reference, Some(&mine)),
            never_runs,
        )
        .await
        .unwrap_err();
    assert_eq!(code(&e).as_deref(), Some("confirmation_changed"));
}

/// An install the updater leaves alone gets its own answer, with what to do instead.
#[cfg(unix)]
#[test]
fn an_install_that_is_left_alone_says_what_to_do() {
    use crate::update_policy::{
        AttemptOutcome, HOMEBREW_EXIT, NOT_IN_PLACE, NOT_IN_PLACE_EXIT, USE_HOMEBREW,
    };
    use std::os::unix::process::ExitStatusExt;
    for (exit, want, words) in [
        (HOMEBREW_EXIT, "managed_by_homebrew", USE_HOMEBREW),
        (NOT_IN_PLACE_EXIT, "cant_update_in_place", NOT_IN_PLACE),
    ] {
        let status = || Ok(std::process::ExitStatus::from_raw(exit << 8));
        let err = self_update_answer(status()).unwrap_err();
        assert_eq!(code(&err).as_deref(), Some(want));
        assert_eq!(err.message, words);
        assert!(
            words.to_lowercase().contains("nothing was changed"),
            "{words}"
        );
        assert_eq!(
            AttemptOutcome::of_run(&status()),
            AttemptOutcome::Refused(want)
        );
    }
}

/// Orbit's own refusal, before the updater ran, reaches the agent with its sentence and a code.
#[test]
fn a_refusal_before_the_updater_ran_keeps_its_words() {
    let why = "Orbit can't tell where it is installed. Nothing was changed.";
    let run = || Err(std::io::Error::new(std::io::ErrorKind::Unsupported, why));
    let err = self_update_answer(run()).unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("cant_update_in_place"));
    assert_eq!(err.message, why);
    assert_eq!(
        crate::update_policy::AttemptOutcome::of_run(&run()),
        crate::update_policy::AttemptOutcome::Refused("cant_update_in_place")
    );
}
