//! Withdrawing a waiting permission update.
use super::super::discard::write_test_setup_review;
use super::*;
use crate::tools::proposal_journal::{ReviewedAttempt, Status, persist_reviewed_attempt};

fn cfg() -> crate::settings::MachineConfig {
    serde_json::from_value(serde_json::json!({
        "chain": "mainnet",
        "safe": Address::repeat_byte(0x5a),
        "module": Address::repeat_byte(0x6b),
    }))
    .unwrap()
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

fn presentations(dir: &Path) -> crate::onboard::headless::PresentationStore {
    crate::onboard::headless::PresentationStore::open(dir)
}

/// The saved setup review, turned into a permission update at `nonce`.
fn write_update(dir: &Path, nonce: u64) -> B256 {
    let digest = write_test_setup_review(dir, "demo", &cfg(), nonce);
    let path = binding_path(dir, "demo");
    let mut b: Binding = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    b.previous = Some(PreviousRoot {
        source: "s".into(),
        root: B256::repeat_byte(1),
        file_hash: B256::ZERO,
    });
    std::fs::write(&path, serde_json::to_vec(&b).unwrap()).unwrap();
    digest
}

fn withdraw(
    dir: &Path,
    nonce: NonceState,
    remote: Option<Remote>,
) -> Result<Option<B256>, McpError> {
    withdraw_update(dir, "demo", &cfg(), nonce, remote, &presentations(dir))
}

/// The update is marked and its signing request closed; every file stays, so a batch the owner
/// signs from an earlier file is still finished.
#[test]
fn a_withdrawn_update_keeps_its_files_and_closes_its_signing_request() {
    let dir = tmp();
    let digest = write_update(dir.path(), 4);
    let shown_in = presentations(dir.path());
    let shown = shown_in.present(
        crate::onboard::headless::Subject::Batch {
            safe: cfg().safe,
            nonce: 4,
        },
        digest,
        vec![],
    );
    let binding = std::fs::read(binding_path(dir.path(), "demo")).unwrap();
    assert!(!is_withdrawn(dir.path(), "demo", digest));
    let out = withdraw_update(
        dir.path(),
        "demo",
        &cfg(),
        NonceState::Waiting,
        None,
        &shown_in,
    );
    assert_eq!(out.unwrap(), Some(digest));
    assert!(is_withdrawn(dir.path(), "demo", digest));
    assert!(!is_withdrawn(dir.path(), "demo", B256::repeat_byte(9)));
    assert_eq!(
        std::fs::read(binding_path(dir.path(), "demo")).unwrap(),
        binding
    );
    assert!(artifact_path(dir.path(), "demo", digest).is_file());
    assert!(shown_in.recall(&shown).is_err());
    // Prepared again, even as the same batch, it waits again.
    forget(dir.path(), "demo").unwrap();
    assert!(!is_withdrawn(dir.path(), "demo", digest));
    forget(dir.path(), "demo").unwrap();
}

/// An update in the Safe app, or one that may have run, is not withdrawn and stays waiting.
#[test]
fn an_update_that_can_still_be_approved_elsewhere_or_may_have_run_is_not_withdrawn() {
    for (attempt, remote, nonce, code) in [
        (
            Some(Status::Proposed),
            None,
            NonceState::Waiting,
            Some("permission_update_in_safe_app"),
        ),
        (
            Some(Status::Unknown),
            Some(Remote::Unknown),
            NonceState::Waiting,
            Some("permission_update_in_safe_app"),
        ),
        (
            None,
            None,
            NonceState::RanOrUnknown,
            Some("permission_update_may_have_run"),
        ),
        (
            Some(Status::Unknown),
            Some(Remote::Absent),
            NonceState::Waiting,
            None,
        ),
        (Some(Status::Refused), None, NonceState::Waiting, None),
        (None, None, NonceState::CannotRun, None),
    ] {
        let dir = tmp();
        let digest = write_update(dir.path(), 3);
        if let Some(status) = attempt {
            let b: Binding =
                serde_json::from_slice(&std::fs::read(binding_path(dir.path(), "demo")).unwrap())
                    .unwrap();
            persist_reviewed_attempt(
                dir.path(),
                &ReviewedAttempt {
                    schema_version: 1,
                    machine: "demo".into(),
                    kind: "root_update".into(),
                    safe_tx_hash: digest,
                    preimage: b.preimage,
                    sender: Address::with_last_byte(5),
                    service_host: "https://api.safe.global".into(),
                    created_at: 0,
                    status,
                    rate_limited: false,
                },
                false,
            )
            .unwrap();
        }
        let out = withdraw(dir.path(), nonce, remote);
        match code {
            Some(code) => {
                let e = out.unwrap_err();
                assert_eq!(e.data.clone().unwrap()["code"], code);
                assert!(!e.message.contains('_'), "plain words: {}", e.message);
                assert!(!is_withdrawn(dir.path(), "demo", digest));
            }
            None => {
                assert_eq!(out.unwrap(), Some(digest));
                assert!(is_withdrawn(dir.path(), "demo", digest));
            }
        }
    }
}

/// Nothing bound, a first setup batch and a finalized update are not waiting updates.
#[test]
fn only_an_unfinished_update_is_withdrawn() {
    let dir = tmp();
    let none = |dir: &Path| withdraw(dir, NonceState::Waiting, None).unwrap().is_none();
    assert!(none(dir.path()));
    let digest = write_test_setup_review(dir.path(), "demo", &cfg(), 4);
    assert!(none(dir.path()));
    write_update(dir.path(), 4);
    let path = binding_path(dir.path(), "demo");
    let mut b: Binding = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    b.finalized = true;
    std::fs::write(&path, serde_json::to_vec(&b).unwrap()).unwrap();
    assert!(none(dir.path()));
    assert!(!is_withdrawn(dir.path(), "demo", digest));
}
