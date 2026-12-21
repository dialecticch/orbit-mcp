use super::*;
use crate::owner::onchain_pause::OnchainState as S;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn body(kind: &str, extra: &str) -> Vec<u8> {
    format!(
        r#"{{"v":1,"kind":"{kind}","pause_id":"{ID}","onchain":true,"created_at":1000{extra}}}"#
    )
    .into_bytes()
}

/// The page's body (portal-core.js `pauseBody`) parses into the one relay input.
#[test]
fn the_pages_pause_parses_into_the_one_input() {
    let p = parse(&body("pause", "")).unwrap();
    assert_eq!(p.input, RelayInput::Pause { onchain: true });
    assert_eq!((p.pause_id.as_str(), p.created_at), (ID, 1000));
}

/// §4.4: any other kind (resume above all), any other field, another version or a malformed id
/// is refused.
#[test]
fn anything_but_a_pause_is_refused() {
    for kind in ["resume", "unpause", "approve", "settings", ""] {
        assert_eq!(parse(&body(kind, "")), Err(Refused::UnknownKind), "{kind}");
    }
    assert_eq!(
        parse(&body("pause", r#","paused":false"#)),
        Err(Refused::Malformed)
    );
    assert_eq!(
        parse(br#"{"v":2,"kind":"pause","pause_id":"0123456789abcdef0123456789abcdef","onchain":false,"created_at":1}"#),
        Err(Refused::Malformed)
    );
    for id in [
        "0123456789ABCDEF0123456789ABCDEF",
        "0123",
        "zz23456789abcdef0123456789abcdef",
    ] {
        let b =
            format!(r#"{{"v":1,"kind":"pause","pause_id":"{id}","onchain":false,"created_at":1}}"#);
        assert_eq!(parse(b.as_bytes()), Err(Refused::Malformed), "{id}");
    }
    assert_eq!(parse(b"not json"), Err(Refused::Malformed));
}

/// A pause sealed by the page under slot `seq` opens only under that slot and that inbox.
#[test]
fn a_pause_opens_only_under_its_own_slot_and_inbox() {
    let keys = crate::portal::keys::PairingKeys::from_secret(&[7u8; 32]);
    let m = [3u8; 16];
    let sealed = crate::portal::keys::tests_seal_p2o(
        &keys,
        &crate::portal::snapshot::inbox_aad(&m, "p2o", 2),
        &body("pause", ""),
    );
    assert!(open(&keys, &m, 2, &sealed).is_ok());
    assert_eq!(open(&keys, &m, 3, &sealed), Err(Refused::Unreadable));
    assert_eq!(
        open(&keys, &[4u8; 16], 2, &sealed),
        Err(Refused::Unreadable)
    );
    let other = crate::portal::keys::PairingKeys::from_secret(&[8u8; 32]);
    assert_eq!(open(&other, &m, 2, &sealed), Err(Refused::Unreadable));
    assert_eq!(
        open(&keys, &m, 2, &vec![0u8; PAUSE_MAX + 1]),
        Err(Refused::TooBig)
    );
}

/// Each pause once; none made before the owner's last resume.
#[test]
fn a_pause_is_applied_once_and_never_from_before_a_resume() {
    let p = parse(&body("pause", "")).unwrap();
    let mut seen = Seen::default();
    assert_eq!(decide(&p, &seen, None), Decision::Apply(p.input));
    assert_eq!(
        decide(&p, &seen, Some(1000)),
        Decision::Apply(p.input),
        "same second applies"
    );
    assert_eq!(decide(&p, &seen, Some(1001)), Decision::OlderThanResume);
    seen.take(ID, 5, None);
    assert_eq!(decide(&p, &seen, None), Decision::Seen);
}

/// Receipts: the latest few are kept, ids until the pairing ends.
#[test]
fn receipts_keep_the_latest_and_the_record_follows_live_pairings() {
    let dir = tempfile::tempdir().unwrap();
    let mut seen = Seen::default();
    for i in 0..6u64 {
        let id = format!("{i:032x}");
        seen.take(
            &id,
            i,
            Some(PauseReceipt {
                pause_id: id.clone(),
                applied_at: i,
                done: "soft".into(),
                note: String::new(),
            }),
        );
    }
    assert_eq!(seen.receipts.len(), RECEIPTS_KEPT);
    assert_eq!(seen.receipts[0].applied_at, 2);
    assert_eq!(seen.ids.len(), 6);
    save(dir.path(), "a", &seen, &["a".into(), "b".into()]).unwrap();
    save(dir.path(), "b", &Seen::default(), &["a".into(), "b".into()]).unwrap();
    assert_eq!(load(dir.path(), "a").unwrap(), seen);
    // "a" ended: its record goes with the next save.
    save(dir.path(), "b", &Seen::default(), &["b".into()]).unwrap();
    assert_eq!(load(dir.path(), "a").unwrap(), Seen::default());
    assert_eq!(receipts(dir.path(), "a"), vec![]);
}

/// What the receipt says for an on-chain pause.
#[test]
fn the_receipt_says_what_the_networks_did() {
    assert_eq!(onchain_done(&[S::Paused, S::Sent]), "onchain");
    assert_eq!(
        onchain_done(&[S::Paused, S::WaitingForYou]),
        "waiting_owner"
    );
    assert_eq!(onchain_done(&[S::Paused, S::Unknown]), "soft");
    assert_eq!(onchain_done(&[]), "soft");
}

/// §4.5: no relay message reaches the owner page's HTTP router. Over every route in its table (a
/// new route is covered without touching this test): the intake's code names none of them, and
/// it holds no router, handler or request machinery. Resume is not reachable: the intake only
/// ever sets the pause, and asks the on-chain pause for its pause action only.
#[test]
fn no_relay_message_reaches_any_owner_route() {
    let intake = [
        ("portal/pause.rs", include_str!("pause.rs")),
        (
            "tools/portal_pause.rs",
            include_str!("../tools/portal_pause.rs"),
        ),
    ];
    for (method, route, _) in crate::owner::ROUTES {
        if route.len() < 2 {
            continue; // "/" appears in any path text
        }
        for (file, text) in intake {
            assert!(
                !text.contains(&format!("\"{route}\"")),
                "{file} names the owner route {method} {route}"
            );
        }
    }
    for (file, text) in intake {
        for word in [
            "axum",
            "Router",
            "oneshot",
            "AppState",
            "HeaderMap",
            "::ROUTE",
            "agent_post",
            "onchain_post",
            "Action::Resume",
            "set_paused(&ctx.indexer, false)",
        ] {
            assert!(!text.contains(word), "{file} holds {word}");
        }
    }
    let glue = intake[1].1;
    assert_eq!(glue.matches("set_paused(").count(), 1);
    assert!(glue.contains("set_paused(&ctx.indexer, true)"));
    assert_eq!(glue.matches("onchain_pause::run(").count(), 1);
    assert!(glue.contains("onchain_pause::run(&ctx, Some(self), Action::Pause)"));
    // The one variant, matched without a catch-all: a second variant fails to compile here.
    let RelayInput::Pause { onchain: _ } = RelayInput::Pause { onchain: false };
}
