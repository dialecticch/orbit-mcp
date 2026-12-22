//! The every-minute loop's two duties added for 0.1.19: a paired browser's inbox the relay dropped
//! (every relay restart drops all mailboxes) is opened again, and an on-chain pause that was sent
//! gets follow-up snapshots until one reads it paused.
use super::*;
use crate::portal::snapshot::{OnchainPause, Parts};
use crate::relay::fake::FakeRelay;
use crate::relay::portal::PageTokens;
use crate::relay::returns::Setup;
use crate::relay::transport::{HttpRequest, Method};
use crate::tools::portal_link::OnchainSeen;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;

const START: u64 = 1_800_000_000;
const S: [u8; 32] = [7; 32];

fn relay() -> (FakeRelay, Setup<FakeRelay>) {
    let fake = FakeRelay::new(START);
    let setup = Setup::new(
        Client::new(fake.clone(), "https://relay.test", "https://curator.test").unwrap(),
        "dlk_test_only",
    );
    (fake, setup)
}

/// The page writes message `seq` into the pairing's inbox with its own write token.
async fn page_writes(fake: &FakeRelay, inbox: &PortalMailbox, seq: u32) -> u16 {
    let page = PageTokens::inbox(&S);
    fake.send(HttpRequest {
        method: Method::Put,
        url: "fake://relay/v1/message".into(),
        headers: vec![
            ("x-relay-mailbox", inbox.mailbox_header()),
            ("authorization", format!("Bearer {}", B64.encode(page.w))),
            ("x-relay-dir", "p2o".into()),
            ("x-relay-seq", seq.to_string()),
        ],
        body: vec![seq as u8; 60],
    })
    .await
    .unwrap()
    .status
}

/// What `portal_refresh` does to the relay: open the inbox (again), then upload a snapshot.
async fn reopen(setup: &Setup<FakeRelay>, inbox: &PortalMailbox, seq: u32, now: u64) {
    let pass = setup.pass(now).await.unwrap();
    setup.client().open_portal(inbox, &pass, now).await.unwrap();
    setup
        .client()
        .write_o2p(inbox, seq, &[1; 64], now)
        .await
        .unwrap();
}

/// A relay restart: the read says the inbox is gone (before 0.1.19 the read stopped quietly and
/// nothing reopened it: the page could neither read Orbit nor send a pause until the next
/// refresh); a page pause written meanwhile is refused; once reopened, the page's pause gets
/// through and is read.
#[tokio::test]
async fn after_a_relay_restart_the_inbox_reads_gone_and_a_reopen_takes_pauses_again() {
    let (fake, setup) = relay();
    let now = fake.now();
    let inbox = PortalMailbox::inbox(&S, None, now + 3600, now).unwrap();
    reopen(&setup, &inbox, 1, now).await;
    assert_eq!(page_writes(&fake, &inbox, 1).await, 201);
    let read = read_inbox(setup.client(), &inbox, now).await;
    assert_eq!((read.msgs.len(), read.gone), (1, false));

    // The relay restarts: every mailbox is dropped.
    fake.set_off(true);
    fake.set_off(false);
    let read = read_inbox(setup.client(), &inbox, now).await;
    assert!(read.gone, "the dropped inbox reads as gone");
    assert!(read.msgs.is_empty());
    assert_ne!(
        page_writes(&fake, &inbox, 1).await,
        201,
        "while it is gone the page can't send a pause"
    );

    // Reopened (with a fresh snapshot): the page's pause gets through and is read. (The fake
    // keeps one snapshot slot; the restarted mailbox is new, so slot 1 is free again.)
    reopen(&setup, &inbox, 1, now).await;
    assert_eq!(page_writes(&fake, &inbox, 1).await, 201);
    let read = read_inbox(setup.client(), &inbox, now).await;
    assert_eq!((read.msgs.len(), read.gone), (1, false));
}

/// A gone inbox is reopened at most once a minute per pairing, each pairing on its own.
#[test]
fn a_gone_inbox_is_reopened_at_most_once_a_minute_per_pairing() {
    let mut last = BTreeMap::new();
    assert!(reopen_due(&mut last, "a", START));
    assert!(!reopen_due(&mut last, "a", START + REOPEN_EVERY_S - 1));
    assert!(
        reopen_due(&mut last, "b", START + 1),
        "another pairing isn't held back"
    );
    assert!(reopen_due(&mut last, "a", START + REOPEN_EVERY_S));
}

fn seen(paused: bool, running: bool) -> Option<OnchainSeen> {
    Some(OnchainSeen { paused, running })
}

/// After an on-chain pause was sent, the pairing gets a snapshot each tick until one reads every
/// on-chain pause it shows as paused, at most `CONFIRM_TICKS` (before 0.1.19 none came until the
/// next agent call, so the page went on showing "not paused on-chain").
#[test]
fn follow_up_snapshots_stop_once_the_pause_reads_paused_or_after_ten() {
    let mut left = BTreeMap::new();
    left.insert("a".to_string(), (CONFIRM_TICKS, Want::Paused));
    let mut sent = 0;
    while left.contains_key("a") {
        sent += 1;
        confirm_again(&mut left, "a", seen(false, true));
    }
    assert_eq!(sent, CONFIRM_TICKS, "bounded when it never reads paused");

    left.insert("a".to_string(), (CONFIRM_TICKS, Want::Paused));
    assert!(confirm_again(&mut left, "a", seen(false, false)));
    assert!(
        !confirm_again(&mut left, "a", seen(true, false)),
        "read paused: no more"
    );
    assert!(!left.contains_key("a"));
    left.insert("a".to_string(), (CONFIRM_TICKS, Want::Paused));
    assert!(
        !confirm_again(&mut left, "a", None),
        "the pairing ended: no more"
    );
    assert!(
        !confirm_again(&mut left, "b", seen(false, false)),
        "nothing for a pairing not waiting"
    );

    let shows = |paused: &[bool]| Parts {
        onchain_pause: paused
            .iter()
            .map(|&paused| OnchainPause {
                chain: 8453,
                paused,
                read_at: START,
            })
            .collect(),
        ..Parts::default()
    };
    use crate::tools::portal_link::onchain_seen;
    assert_eq!(
        onchain_seen(&shows(&[true, true])),
        seen(true, false).unwrap()
    );
    assert_eq!(
        onchain_seen(&shows(&[false, false])),
        seen(false, true).unwrap()
    );
    assert_eq!(
        onchain_seen(&shows(&[true, false])),
        seen(false, false).unwrap()
    );
    assert_eq!(
        onchain_seen(&shows(&[])),
        seen(false, false).unwrap(),
        "an unread pause settles nothing"
    );
}

/// A resume on the owner page (or a pause made there) reaches every paired browser: the loop
/// reads Orbit's pause flag each tick, and a change owes every pairing snapshots. After a resume
/// they go on until the on-chain pause reads running, at most `CONFIRM_TICKS`. Before 0.1.19 the
/// page went on showing "paused", with no Pause button, until the next agent call.
#[test]
fn a_resume_elsewhere_reaches_every_paired_browser() {
    let mut last = None;
    assert_eq!(
        flipped(&mut last, Some(true)),
        None,
        "the first read only records"
    );
    assert_eq!(flipped(&mut last, Some(true)), None);
    assert_eq!(
        flipped(&mut last, None),
        None,
        "an unread flag changes nothing"
    );
    assert_eq!(flipped(&mut last, Some(false)), Some(false), "resumed");
    assert_eq!(flipped(&mut last, Some(true)), Some(true), "paused again");

    let ids = vec!["a".to_string(), "b".to_string()];
    let mut left = BTreeMap::new();
    follow_flip(&mut left, &ids, false);
    assert_eq!(left["a"], (CONFIRM_TICKS, Want::Running));
    assert_eq!(left["b"], (CONFIRM_TICKS, Want::Running));
    // Soft resume shown at the first snapshot; on until the on-chain pause reads running.
    assert!(confirm_again(&mut left, "a", seen(true, false)));
    assert!(!confirm_again(&mut left, "a", seen(false, true)));
    let mut sent = 0;
    while left.contains_key("b") {
        sent += 1;
        confirm_again(&mut left, "b", seen(true, false));
    }
    assert_eq!(sent, CONFIRM_TICKS, "bounded");

    // A pause made elsewhere: one snapshot; a browser following its own pause keeps that.
    left.insert("a".to_string(), (CONFIRM_TICKS, Want::Paused));
    follow_flip(&mut left, &ids, true);
    assert_eq!(left["a"], (CONFIRM_TICKS, Want::Paused));
    assert_eq!(left["b"], (1, Want::Once));
    assert!(
        !confirm_again(&mut left, "b", seen(false, false)),
        "one is enough"
    );

    // The loop reads the flag each tick, before the follow-ups go out.
    let src = include_str!("portal_pause.rs");
    let f = &src[src.find("pub(crate) fn portal_start_loop(").unwrap()..];
    let f = &f[..f.find("\n    }\n").unwrap()];
    let watch = f
        .find(&format!(
            "\n{}service.portal_watch_flag();\n",
            " ".repeat(16)
        ))
        .expect("the loop reads the flag on every tick");
    assert!(watch < f.find("portal_confirm_onchain()").unwrap(), "{f}");
}

/// The same through Orbit itself: a paired browser, Orbit paused, then resumed as the owner page
/// does it (the flag only). The loop's read of the flag owes that pairing follow-up snapshots
/// until the on-chain pause reads running.
#[tokio::test]
async fn orbit_resumed_on_the_owner_page_owes_its_paired_browser_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let toml = format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n",
        dir.path().join("t.db"),
        dir.path().join("audit.jsonl"),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.owner.token_file = dir.path().join("owner-token");
    settings.config_path = Some(dir.path().join("config.toml"));
    let svc = Service::new(settings).await.unwrap();
    crate::owner::portal_pairings::create(
        dir.path(),
        serde_json::json!({"id": "resume-test", "owner": "0x0000000000000000000000000000000000000001",
            "created_unix": 1, "expires_unix": 4_000_000_000_i64, "last_used_unix": null, "secret": "s"}),
    )
    .unwrap();
    *LAST_PAUSED.lock().unwrap() = None;
    CONFIRMING.lock().unwrap().remove("resume-test");
    let indexer = &svc.pipeline().indexer;

    crate::owner::agent_state::set_paused(indexer, true).unwrap();
    svc.portal_watch_flag();
    assert!(
        !CONFIRMING.lock().unwrap().contains_key("resume-test"),
        "first read records only"
    );

    crate::owner::agent_state::set_paused(indexer, false).unwrap();
    svc.portal_watch_flag();
    assert_eq!(
        CONFIRMING.lock().unwrap().remove("resume-test"),
        Some((CONFIRM_TICKS, Want::Running)),
        "the resume is owed to the paired browser"
    );
    svc.portal_watch_flag();
    assert!(
        !CONFIRMING.lock().unwrap().contains_key("resume-test"),
        "no change, nothing owed"
    );
}

/// With no pairing, the loop doesn't start and nothing goes to the relay: Orbit's network use is
/// as before.
#[test]
fn with_no_pairing_the_loop_never_starts() {
    let src = include_str!("portal_pause.rs");
    let f = &src[src.find("pub(crate) fn portal_start_loop(").unwrap()..];
    let f = &f[..f.find("\n    }\n").unwrap()];
    let empty = f.find("l.is_empty()").expect("checks for pairings");
    let spawn = f.find("tokio::spawn").expect("starts the loop");
    let started = f.find("LOOP_STARTED.swap").expect("once per process");
    assert!(empty < started && started < spawn, "{f}");
}

/// A browser paired while Orbit runs starts the loop at once: the pairing is stored, then the
/// loop is started, in the same step. Before, it started only at the next agent call, so a relay
/// restart left a page paired on an idle agent unreadable.
#[test]
fn pairing_a_browser_starts_the_loop() {
    let src = include_str!("portal_link.rs");
    let paired = &src[src
        .find("crate::owner::portal_pairings::create(")
        .expect("pairing stored")..];
    let paired = &paired[..paired.find("Ok(())").unwrap()];
    assert!(
        paired.contains(&format!("\n{}after.portal_start_loop();\n", " ".repeat(20))),
        "{paired}"
    );
}

/// After a move Orbit made, the paired browsers are owed one snapshot without the old Hyperliquid
/// reading, then one with a reading from after the move. No Hyperliquid read before it settled,
/// none once told, and none for an old move.
#[test]
fn a_move_owes_the_paired_browsers_a_snapshot_and_then_one_read() {
    use crate::tools::portal_link::{MoveDue, move_due};
    let m = 1_000;
    let old = Some(900);
    assert_eq!(move_due(m, old, None, m + 5), MoveDue::Saved);
    assert_eq!(move_due(m, old, Some((m, false)), m + 30), MoveDue::No);
    assert_eq!(move_due(m, old, Some((m, false)), m + 70), MoveDue::Read);
    assert_eq!(move_due(m, None, Some((m, false)), m + 300), MoveDue::Read);
    // Someone else's read already shows it.
    assert_eq!(
        move_due(m, Some(m + 65), Some((m, false)), m + 70),
        MoveDue::Saved
    );
    assert_eq!(
        move_due(m, Some(m + 65), Some((m, true)), m + 130),
        MoveDue::No
    );
    // A second move starts again; an old one is left to the ordinary refresh.
    assert_eq!(
        move_due(m + 200, old, Some((m, true)), m + 205),
        MoveDue::Saved
    );
    assert_eq!(move_due(m, old, None, m + 3_600), MoveDue::No);
}

/// Hyperliquid read cut off, then refusing: the paired page's total is never complete, the earlier
/// reading keeps its own time, and one from before Orbit's own move is not added.
#[tokio::test]
async fn hyperliquid_not_answering_never_makes_a_complete_total() {
    use crate::portal::snapshot::{HoldingKind, Priced};
    use crate::reads::hypercore_holdings::{HlItem, HlReading, HlRow, note_move, put_reading};
    let dir = tempfile::tempdir().unwrap();
    let safe = alloy::primitives::Address::repeat_byte(0xd7);
    let toml = format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n\
         [rpc_urls]\nhyperevm = \"http://127.0.0.1:9\"\n\
         [safes.trading]\nchain = \"hyperevm\"\nsafe = \"{safe:#x}\"\nmodule = \"{:#x}\"\n\
         rootfile = \"local:{}/tests/fixtures/base_rootfile.toml\"\n",
        dir.path().join("t.db"),
        dir.path().join("audit.jsonl"),
        alloy::primitives::Address::repeat_byte(0xd8),
        env!("CARGO_MANIFEST_DIR"),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.owner.token_file = dir.path().join("owner-token");
    settings.config_path = Some(dir.path().join("config.toml"));
    let svc = Service::new(settings).await.unwrap();
    let now = unix_now() as i64;
    let earlier = HlReading {
        rows: vec![HlRow {
            account: format!("{safe:#x}"),
            item: HlItem::Equity { dex: 0 },
            name: "Perp account".into(),
            asset: String::new(),
            units: None,
            value: Some(crate::portfolio::Signed::parse_humanized("1000", 18).unwrap()),
            last_known: false,
            counted: true,
            at_unix: now - 1_200,
        }],
        ..Default::default()
    };
    put_reading(safe, earlier.clone());
    let owned = ["trading".to_string()];
    let shown = || crate::owner::portal_holdings::gather(&svc, &owned, now);
    let money = |h: &crate::portal::snapshot::Holdings| {
        let hl = h.rows.iter().filter(|r| r.kind == HoldingKind::HlEquity);
        hl.map(|r| (r.priced, r.as_of)).collect::<Vec<_>>()
    };

    // Cut off at once: the earlier reading stays, and says so.
    svc.portal_read_money(std::time::Duration::ZERO).await;
    let h = shown().await;
    assert!(!h.complete);
    assert_eq!(money(&h), [(Priced::LastKnown, now - 1_200)]);

    // Orbit moved money since: that reading isn't added.
    note_move(&svc.pipeline().indexer, safe, now - 600);
    let h = shown().await;
    assert!(!h.complete && money(&h).is_empty());
    assert!(h.not_read.iter().any(|n| n.what == "hyperliquid"));
}
