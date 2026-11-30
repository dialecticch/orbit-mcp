use super::*;

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-10-19T08:30:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc)
}

struct Saved {
    dir: tempfile::TempDir,
    operator: Address,
    guardian: Address,
}

/// A real saved agent wallet with no password
/// file, and a real guardian with its password file.
fn locked_state() -> Saved {
    let dir = tempfile::tempdir().unwrap();
    let ks = dir.path().join("keystore");
    let role = |r| crate::keystore_wizard::parse_role(Some(r)).unwrap();
    let (_, operator) =
        crate::keystore_wizard::create(&ks, role("operator"), "operator-pass").unwrap();
    let (_, guardian) =
        crate::keystore_wizard::create(&ks, role("guardian"), "guardian-pass").unwrap();
    std::fs::write(ks.join("guardian.pass"), "guardian-pass\n").unwrap();
    Saved {
        dir,
        operator,
        guardian,
    }
}

fn nets(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| (*s).to_string()).collect()
}

fn zero() -> Usage {
    Usage::default()
}

fn free() -> Bindings {
    Bindings::default()
}

#[tokio::test]
async fn offered_only_when_every_wallet_is_unused_on_every_network() {
    let s = locked_state();
    let networks = nets(&["base", "mainnet"]);
    let seen = std::sync::Mutex::new(Vec::new());
    let first = check(s.dir.path(), &networks, &free(), |n, a| {
        seen.lock().unwrap().push((n, a));
        async { Ok(zero()) }
    })
    .await
    .unwrap();
    assert_eq!(first.verdict, Verdict::NeverUsed);
    assert_eq!(
        first.wallets,
        [
            SavedWallet {
                role: "operator",
                address: s.operator
            },
            SavedWallet {
                role: "guardian",
                address: s.guardian
            }
        ]
    );
    // Both wallets, on both networks.
    assert_eq!(seen.lock().unwrap().len(), 4);

    // Native funds, a transaction, or USDC/WETH alone (a gasless payment
    // leaves the nonce at 0) are each a use.
    for used in [
        Usage {
            balance: U256::from(1),
            ..zero()
        },
        Usage { nonce: 1, ..zero() },
        Usage {
            tokens: U256::from(1),
            ..zero()
        },
    ] {
        let guardian = s.guardian;
        let c = check(s.dir.path(), &networks, &free(), |n, a| {
            let hit = n == "mainnet" && a == guardian;
            async move { Ok(if hit { used } else { zero() }) }
        })
        .await
        .unwrap();
        assert_eq!(c.verdict, Verdict::Used, "{used:?}");
    }
}

#[tokio::test]
async fn a_wallet_a_configured_safe_uses_is_never_offered() {
    let s = locked_state();
    let named = Bindings {
        named: [s.guardian].into(),
        setup_finished: false,
    };
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let c = check(s.dir.path(), &nets(&["base"]), &named, |_, _| {
        reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async { Ok(zero()) }
    })
    .await
    .unwrap();
    assert_eq!(c.verdict, Verdict::Used);
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);

    let finished = Bindings {
        named: BTreeSet::new(),
        setup_finished: true,
    };
    let c = check(s.dir.path(), &nets(&["base"]), &finished, |_, _| async {
        Ok(zero())
    })
    .await
    .unwrap();
    assert_eq!(c.verdict, Verdict::Used);
    let refused = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        || finished.clone(),
        || true,
        |_, _| async { Ok(zero()) },
        now(),
        &RealFiles,
    )
    .await
    .unwrap_err();
    assert_eq!(refused, Refusal::Used);
    assert!(s.dir.path().join("keystore/guardian.json").exists());
}

#[tokio::test]
async fn any_failed_read_means_no_offer() {
    let s = locked_state();
    let c = check(
        s.dir.path(),
        &nets(&["base", "mainnet"]),
        &free(),
        |n, _| async move {
            if n == "base" {
                Err("connection refused".to_string())
            } else {
                Ok(zero())
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(c.verdict, Verdict::Unconfirmed);
    assert_eq!(message(c.verdict), UNCONFIRMED);

    // No network configured is not "unused everywhere".
    let none = check(s.dir.path(), &[], &free(), |_, _| async { Ok(zero()) })
        .await
        .unwrap();
    assert_eq!(none.verdict, Verdict::Unconfirmed);
}

#[tokio::test]
async fn a_guardian_whose_key_does_not_match_its_address_is_unconfirmed() {
    let s = locked_state();
    let ks = s.dir.path().join("keystore");
    // The recorded address is not covered by the key file's checksum: with its
    // password file present, the guardian is opened and compared.
    let original = std::fs::read(ks.join("guardian.json")).unwrap();
    let mut doc: serde_json::Value = serde_json::from_slice(&original).unwrap();
    doc["address"] = serde_json::json!("3333333333333333333333333333333333333333");
    std::fs::write(ks.join("guardian.json"), doc.to_string()).unwrap();
    let c = check(s.dir.path(), &nets(&["base"]), &free(), |_, _| async {
        Ok(zero())
    })
    .await
    .unwrap();
    assert_eq!(c.verdict, Verdict::Unconfirmed);

    // A wrong password file is unconfirmed too.
    std::fs::write(ks.join("guardian.json"), original).unwrap();
    std::fs::write(ks.join("guardian.pass"), "wrong").unwrap();
    let c = check(s.dir.path(), &nets(&["base"]), &free(), |_, _| async {
        Ok(zero())
    })
    .await
    .unwrap();
    assert_eq!(c.verdict, Verdict::Unconfirmed);
}

#[tokio::test]
async fn nothing_saved_is_nothing_to_check() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        check(dir.path(), &nets(&["base"]), &free(), |_, _| async {
            Ok(zero())
        })
        .await
        .is_none()
    );
}

#[tokio::test]
async fn the_click_moves_the_checked_files_and_deletes_nothing() {
    let s = locked_state();
    let ks = s.dir.path().join("keystore");
    let before: Vec<(String, Vec<u8>)> = ["operator.json", "guardian.json", "guardian.pass"]
        .iter()
        .map(|f| (f.to_string(), std::fs::read(ks.join(f)).unwrap()))
        .collect();
    let (checked, done) = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || true,
        |_, _| async { Ok(zero()) },
        now(),
        &RealFiles,
    )
    .await
    .unwrap();
    assert_eq!(checked.verdict, Verdict::NeverUsed);
    assert_eq!(
        done.folder,
        s.dir.path().join("set-aside").join("20261019T083000Z")
    );
    assert_eq!(
        done.files,
        ["operator.json", "guardian.json", "guardian.pass"]
    );
    for (name, bytes) in before {
        assert!(!ks.join(&name).exists(), "{name} left the keystore dir");
        assert_eq!(std::fs::read(done.folder.join(&name)).unwrap(), bytes);
    }
    // A fresh setup sees no saved wallet.
    assert_eq!(saved_wallets(s.dir.path()).unwrap(), None);
    assert!(DONE.contains("can be moved back") && !DONE.contains('/'));
}

/// Fails the Nth forward move, and optionally every restore.
struct Faulty {
    fail_move_at: usize,
    fail_restore: bool,
    moves: std::sync::atomic::AtomicUsize,
}

impl FileOps for Faulty {
    fn move_in(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let n = self.moves.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if n == self.fail_move_at {
            return Err(std::io::Error::other("injected move failure"));
        }
        RealFiles.move_in(from, to)
    }

    fn put_back(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        if self.fail_restore {
            return Err(std::io::Error::other("injected restore failure"));
        }
        RealFiles.put_back(from, to)
    }
}

#[tokio::test]
async fn a_failed_move_puts_every_file_back() {
    let s = locked_state();
    let ks = s.dir.path().join("keystore");
    let ops = Faulty {
        fail_move_at: 2,
        fail_restore: false,
        moves: Default::default(),
    };
    let refused = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || true,
        |_, _| async { Ok(zero()) },
        now(),
        &ops,
    )
    .await
    .unwrap_err();
    assert!(matches!(refused, Refusal::Move(_)), "{refused:?}");
    assert_eq!(refused.code(), "set_aside_failed");
    for name in ["operator.json", "guardian.json", "guardian.pass"] {
        assert!(ks.join(name).is_file(), "{name} was not put back");
    }
    assert!(!s.dir.path().join("set-aside/20261019T083000Z").exists());
}

#[tokio::test]
async fn a_failed_restore_is_reported_and_the_files_are_kept() {
    let s = locked_state();
    let ks = s.dir.path().join("keystore");
    let ops = Faulty {
        fail_move_at: 3,
        fail_restore: true,
        moves: Default::default(),
    };
    let refused = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || true,
        |_, _| async { Ok(zero()) },
        now(),
        &ops,
    )
    .await
    .unwrap_err();
    let Refusal::Stranded {
        folder,
        moved,
        failed,
    } = &refused
    else {
        panic!("{refused:?}");
    };
    assert_eq!(refused.code(), "set_aside_incomplete");
    assert_eq!(moved, &["operator.json", "guardian.json"]);
    assert_eq!(failed.len(), 2, "{failed:?}");
    // Never deleted: the moved files are in the folder, the third is in place.
    assert!(folder.join("operator.json").is_file() && folder.join("guardian.json").is_file());
    assert!(ks.join("guardian.pass").is_file());
    let words = refused.message();
    assert!(words.contains("couldn’t put every file back") && words.contains(KEPT_WHERE));
    assert!(!words.contains("nothing changed"));
}

#[test]
fn a_restore_never_replaces_a_file_at_the_old_path() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("aside"), dir.path().join("back"));
    std::fs::write(&from, "old").unwrap();
    std::fs::write(&to, "new wallet").unwrap();
    assert!(RealFiles.put_back(&from, &to).is_err());
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "new wallet");
    assert_eq!(std::fs::read_to_string(&from).unwrap(), "old");
}

#[tokio::test]
async fn the_click_rechecks_and_refuses_when_the_chain_shows_use() {
    let s = locked_state();
    let ks = s.dir.path().join("keystore");
    let refused = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || true,
        |_, _| async { Ok(Usage { nonce: 3, ..zero() }) },
        now(),
        &RealFiles,
    )
    .await
    .unwrap_err();
    assert_eq!(refused, Refusal::Used);
    assert_eq!(refused.code(), "wallets_used");
    assert!(ks.join("operator.json").exists() && ks.join("guardian.pass").exists());
    assert!(!s.dir.path().join("set-aside").exists());

    let failed = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || true,
        |_, _| async { Err("timeout".to_string()) },
        now(),
        &RealFiles,
    )
    .await
    .unwrap_err();
    assert_eq!(failed, Refusal::Unconfirmed);

    // A wallet Orbit can use again is never set aside.
    let unlocked = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || false,
        |_, _| async { Ok(zero()) },
        now(),
        &RealFiles,
    )
    .await
    .unwrap_err();
    assert_eq!(unlocked, Refusal::NotLocked);
    assert!(ks.join("operator.json").exists());
}

#[tokio::test]
async fn a_second_click_while_one_runs_is_refused() {
    let s = locked_state();
    let _held = lock(s.dir.path()).unwrap();
    let busy = set_aside_if_never_used(
        s.dir.path(),
        &nets(&["base"]),
        free,
        || true,
        |_, _| async { Ok(zero()) },
        now(),
        &RealFiles,
    )
    .await
    .unwrap_err();
    assert_eq!(busy, Refusal::Busy);
    assert!(s.dir.path().join("keystore/operator.json").exists());
}

#[test]
fn the_words_are_plain() {
    let stranded = Refusal::Stranded {
        folder: PathBuf::from("/x"),
        moved: vec![],
        failed: vec![],
    }
    .message();
    for words in [
        OFFER,
        USED,
        UNCONFIRMED,
        DONE,
        &Refusal::NotLocked.message(),
        &Refusal::Move("x".into()).message(),
        &stranded,
    ] {
        for banned in [
            "nonce",
            "keystore",
            "co-owner",
            "RPC",
            "rpc",
            "passphrase",
            "operator",
            "USDC",
            "/",
        ] {
            assert!(!words.contains(banned), "{banned} in {words}");
        }
    }
}
