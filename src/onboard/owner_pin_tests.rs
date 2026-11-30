//! The owner pin store and its verdicts.
use super::*;
use crate::onboard::quick_setup::{ExpectedOwners, QuickSetupInputs, Receipt};

const SAFE: Address = Address::repeat_byte(0x5a);
const A: Address = Address::repeat_byte(0xa1);
const B: Address = Address::repeat_byte(0xb2);
const ATTACKER: Address = Address::repeat_byte(0xee);

fn pin(owners: &[Address], threshold: u64) -> OwnerPin {
    OwnerPin::new(8453, SAFE, owners, threshold, PinSource::OwnerPage).unwrap()
}

#[test]
fn a_matching_live_set_returns_the_pinned_owners_in_any_order() {
    let got = judge(Ok(Some(pin(&[A, B], 2))), &[B, A], 2).unwrap();
    assert_eq!(got, {
        let mut v = vec![A, B];
        v.sort();
        v
    });
}

#[test]
fn a_hostile_live_set_is_refused() {
    // The connection adds a wallet the agent holds.
    assert_eq!(
        judge(Ok(Some(pin(&[A], 1))), &[A, ATTACKER], 1),
        Err(PinVerdict::Changed)
    );
    // ...or replaces the owner outright.
    assert_eq!(
        judge(Ok(Some(pin(&[A], 1))), &[ATTACKER], 1),
        Err(PinVerdict::Changed)
    );
    // ...or keeps the wallets and lowers the approvals needed.
    assert_eq!(
        judge(Ok(Some(pin(&[A, B], 2))), &[A, B], 1),
        Err(PinVerdict::Changed)
    );
    // A duplicated entry is not the same set.
    assert_eq!(
        judge(Ok(Some(pin(&[A], 1))), &[A, A], 1),
        Err(PinVerdict::Changed)
    );
}

#[test]
fn no_record_and_an_unreadable_record_both_refuse() {
    assert_eq!(judge(Ok(None), &[A], 1), Err(PinVerdict::NotRecorded));
    assert!(matches!(
        judge(Err("broken".into()), &[A], 1),
        Err(PinVerdict::Unreadable(_))
    ));
}

#[test]
fn refusals_name_the_owner_page_step_in_plain_words() {
    for v in [
        PinVerdict::NotRecorded,
        PinVerdict::Changed,
        PinVerdict::Unreadable("x".into()),
    ] {
        let s = v.sentence("base-safe");
        assert!(s.contains("Confirm these approval keys"), "{s}");
        assert!(!s.to_lowercase().contains("co-owner"), "{s}");
        assert!(!s.contains("RPC"), "{s}");
    }
    assert!(
        PinVerdict::NotRecorded
            .sentence("base-safe")
            .contains("a Safe smart wallet that you control")
    );
}

#[test]
fn an_invalid_set_never_becomes_a_pin() {
    for (owners, t) in [
        (vec![], 1),
        (vec![A], 0),
        (vec![A], 2),
        (vec![A, A], 1),
        (vec![Address::ZERO], 1),
    ] {
        assert!(
            OwnerPin::new(1, SAFE, &owners, t, PinSource::OwnerPage).is_err(),
            "{owners:?} {t}"
        );
    }
}

#[test]
fn the_store_round_trips_and_refuses_a_corrupt_or_foreign_file() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load(dir.path(), 8453, SAFE).unwrap(), None);
    let p = pin(&[A, B], 1);
    write(dir.path(), &p).unwrap();
    assert_eq!(load(dir.path(), 8453, SAFE).unwrap(), Some(p.clone()));

    // Another Safe's record copied over this one is not "this Safe's".
    let other =
        OwnerPin::new(8453, Address::repeat_byte(1), &[A], 1, PinSource::OwnerPage).unwrap();
    std::fs::write(
        path(dir.path(), 8453, SAFE),
        serde_json::to_vec(&other).unwrap(),
    )
    .unwrap();
    assert!(load(dir.path(), 8453, SAFE).is_err());

    // A corrupt file is an error, never "no record".
    std::fs::write(path(dir.path(), 8453, SAFE), b"{not json").unwrap();
    assert!(load(dir.path(), 8453, SAFE).is_err());
    assert!(trusted(dir.path(), "base", 8453, SAFE).is_err());
}

fn receipts(dir: &Path, deployed: Address, signers: &[Address], inputs: Option<&[Address]>) {
    let store = Store::new(dir.join("quick-setup"));
    let base = |state| Receipt {
        state,
        chain: "base".into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    };
    let mut r = base(QuickSetupState::SafeDeployed);
    r.predicted = Some(deployed);
    r.actual = Some(deployed);
    store.put(&r).unwrap();
    let mut r = base(QuickSetupState::OwnershipTransferred);
    r.expected_owners = Some(ExpectedOwners {
        signers: signers.to_vec(),
        threshold: 1,
        operator: Address::repeat_byte(0x0f),
    });
    store.put(&r).unwrap();
    if let Some(inputs) = inputs {
        let mut r = base(QuickSetupState::CollectInputs);
        r.inputs = Some(QuickSetupInputs {
            signers: inputs.to_vec(),
            threshold: 1,
            tier: None,
            preset: None,
            balance_anchor: None,
            allow_debt: None,
        });
        store.put(&r).unwrap();
    }
}

#[test]
fn quick_setup_receipts_pin_only_their_own_safe() {
    let dir = tempfile::tempdir().unwrap();
    receipts(dir.path(), SAFE, &[A], Some(&[A]));
    let got = trusted(dir.path(), "base", 8453, SAFE).unwrap().unwrap();
    assert_eq!(got.owners, vec![A]);
    assert_eq!(got.source, PinSource::QuickSetupReceipt);
    // The same chain's receipts say nothing about an imported Safe.
    assert_eq!(
        trusted(dir.path(), "base", 8453, Address::repeat_byte(9)).unwrap(),
        None
    );
}

#[test]
fn disagreeing_receipts_are_not_evidence() {
    // Never a hard error the owner cannot get out of; with no stored record, the reference
    // connections decide.
    let dir = tempfile::tempdir().unwrap();
    receipts(dir.path(), SAFE, &[A], Some(&[B]));
    assert!(from_quick_setup(dir.path(), "base", 8453, SAFE).is_err());
    assert_eq!(trusted(dir.path(), "base", 8453, SAFE).unwrap(), None);
}

#[test]
fn receipts_become_the_stored_record_once_trusted() {
    let dir = tempfile::tempdir().unwrap();
    receipts(dir.path(), SAFE, &[A], Some(&[A]));
    assert!(load(dir.path(), 8453, SAFE).unwrap().is_none());
    trusted(dir.path(), "base", 8453, SAFE).unwrap().unwrap();
    assert_eq!(
        load(dir.path(), 8453, SAFE).unwrap().unwrap().owners,
        vec![A]
    );
    // A later rewrite of the setup answers changes nothing.
    receipts(dir.path(), SAFE, &[A], Some(&[B]));
    assert_eq!(
        trusted(dir.path(), "base", 8453, SAFE)
            .unwrap()
            .unwrap()
            .owners,
        vec![A]
    );
}

#[test]
fn a_handed_over_safe_keeps_its_wallets_in_the_setup_answers() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(inputs_change_refusal(dir.path(), "base", &[B], 1), None);
    receipts(dir.path(), SAFE, &[A], None);
    assert_eq!(inputs_change_refusal(dir.path(), "base", &[A], 1), None);
    let words = inputs_change_refusal(dir.path(), "base", &[B], 1).unwrap();
    assert!(words.contains("Nothing was changed"), "{words}");
    assert!(inputs_change_refusal(dir.path(), "base", &[A], 2).is_some());
}

#[test]
fn a_first_record_never_overwrites_evidence() {
    let dir = tempfile::tempdir().unwrap();
    receipts(dir.path(), SAFE, &[A], None);
    // Receipts are evidence: a first record is refused over them.
    assert!(save_first(dir.path(), "base", &pin(&[ATTACKER], 1)).is_err());
    // What is stored is the receipts' answer, never the attempt.
    assert_eq!(
        load(dir.path(), 8453, SAFE).unwrap().unwrap().owners,
        vec![A]
    );
}

#[test]
fn a_first_record_is_written_once_then_needs_a_recorded_signer() {
    let dir = tempfile::tempdir().unwrap();
    save_first(dir.path(), "base", &pin(&[A], 1)).unwrap();
    assert_eq!(
        load(dir.path(), 8453, SAFE).unwrap().unwrap().owners,
        vec![A]
    );
    // A second first record is refused...
    assert!(save_first(dir.path(), "base", &pin(&[ATTACKER], 1)).is_err());
    // ...and so is a replacement signed by a wallet not on record.
    assert!(replace_with_signer(dir.path(), "base", &pin(&[ATTACKER], 1), ATTACKER).is_err());
    assert_eq!(
        load(dir.path(), 8453, SAFE).unwrap().unwrap().owners,
        vec![A]
    );
    // A recorded wallet may replace it.
    replace_with_signer(dir.path(), "base", &pin(&[A, B], 2), A).unwrap();
    assert_eq!(load(dir.path(), 8453, SAFE).unwrap().unwrap().threshold, 2);
}

#[test]
fn a_replacement_signature_is_bound_to_the_record_it_replaces() {
    let first = pin(&[A], 1);
    let second = pin(&[A, B], 1);
    let m1 = replace_message(8453, SAFE, &[A, B], 1, Some(&first));
    let m2 = replace_message(8453, SAFE, &[A, B], 1, Some(&second));
    assert_ne!(
        m1, m2,
        "a signature for one replacement cannot be replayed on another record"
    );
    assert_eq!(
        m1,
        replace_message(8453, SAFE, &[B, A], 1, Some(&first)),
        "order-independent"
    );
    assert!(m1.starts_with("makinaX Safe wallets record\n"), "{m1}");
    assert!(!m1.contains("mandate"), "its own domain: {m1}");
}

/// The owner record and the connection-check records are trust anchors, written like the rest of
/// the state: 0700 directories, 0600 files, with no leftover temporary file.
#[cfg(unix)]
#[test]
fn owner_records_and_connection_checks_are_private_like_the_rest_of_the_state() {
    use crate::onboard::reference_rpc::{SpotOutcome, record_outcome};
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();

    save_first(&state, "base", &pin(&[A], 1)).unwrap();
    assert_eq!(mode(&dir(&state)), 0o700);
    assert_eq!(mode(&path(&state, 8453, SAFE)), 0o600);

    record_outcome(
        &state,
        "base",
        SAFE,
        &SpotOutcome::Diverged("a value".into()),
    );
    record_outcome(&state, "base", SAFE, &SpotOutcome::Agreed);
    for file in ["rpc-agreement.json", "rpc-divergence.json"] {
        assert_eq!(mode(&state.join(file)), 0o600, "{file}");
    }
    assert_eq!(mode(&state), 0o700);

    let mut names: Vec<String> = std::fs::read_dir(dir(&state))
        .unwrap()
        .chain(std::fs::read_dir(&state).unwrap())
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
}

/// A record left world-readable (0644 in a 0755 directory) is made private when it is read, and
/// still reads the same.
#[cfg(unix)]
#[test]
fn an_older_loose_owner_record_is_made_private_when_read() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let set =
        |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    // The saved record itself is the expectation: a second fixture would
    // carry its own `recorded_at` and differ across a second boundary.
    let saved = pin(&[A, B], 2);
    save_first(&state, "base", &saved).unwrap();
    let file = path(&state, 8453, SAFE);
    set(&dir(&state), 0o755);
    set(&file, 0o644);

    let read = load(&state, 8453, SAFE)
        .unwrap()
        .expect("the record is still read");
    assert_eq!(read, saved);
    assert_eq!(mode(&dir(&state)), 0o700);
    assert_eq!(mode(&file), 0o600);
}
