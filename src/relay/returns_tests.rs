//! The signature-return store and wake against the fake relay.

use super::*;
use crate::relay::fake::{FakeRelay, Tamper};

const START: u64 = 1_800_000_000;
const PAGE: &str = "https://orbit.test/sign";
const REQ: &str =
    "#v=1&kind=message&text=VGhpcyBpcyBhIHRlc3QgbWVzc2FnZSwgbG9uZ2VyIHRoYW4gMzIgYnl0ZXM";
const KEY: &str = "dlk_test_only";

fn link() -> String {
    format!("{PAGE}{REQ}")
}

fn setup(fake: &FakeRelay) -> Setup<FakeRelay> {
    Setup::new(
        Client::new(fake.clone(), "https://relay.test", "https://curator.test").unwrap(),
        KEY,
    )
}

fn fragment(full: &str) -> &str {
    &full[full.find('#').unwrap()..]
}

fn row(dir: &Path, reference: &str) -> Option<Row> {
    read(dir)
        .unwrap()
        .returns
        .into_iter()
        .find(|r| r.reference == reference)
}

/// What the sign page would write back for the request in `full`.
fn answer_for(dir: &Path, reference: &str, sig: &str) -> Vec<u8> {
    let p = row(dir, reference).unwrap().pending;
    format!(
        r#"{{"v":1,"kind":"{}","request_hash":"{}","signature":"{sig}","signer_address":null}}"#,
        p.kind, p.request_hash
    )
    .into_bytes()
}

async fn attached(fake: &FakeRelay, s: &Setup<FakeRelay>, dir: &Path, reference: &str) -> String {
    let full = attach(
        Some(s),
        dir,
        reference,
        &link(),
        fake.now() + 3600,
        fake.now(),
    )
    .await;
    assert_ne!(full, link(), "the return was attached");
    full
}

#[tokio::test]
async fn attach_puts_r_last_and_keeps_the_row_private() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;

    assert!(full.starts_with(&link()));
    let r = &full[link().len()..];
    assert!(r.starts_with("&r=") && r.len() == 3 + 43 && !r[3..].contains('&'));
    assert_eq!(fake.mailbox_count(), 1);
    assert_eq!(
        status(dir.path(), "ref-1").unwrap(),
        Some(Status::Sent { at: START })
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for f in [FILE, LOCK_FILE] {
            let mode = std::fs::metadata(dir.path().join(f))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{f}");
        }
    }
    // The secrets stay out of logs.
    let shown = format!("{:?}", row(dir.path(), "ref-1").unwrap());
    assert!(!shown.contains(&r[3..]));
    assert!(!format!("{s:?}").contains(KEY));
}

#[tokio::test]
async fn asking_again_replaces_the_earlier_return() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let first = attached(&fake, &s, dir.path(), "ref-1").await;
    let second = attached(&fake, &s, dir.path(), "ref-1").await;
    assert_ne!(first, second, "a fresh secret every time");
    assert_eq!(read(dir.path()).unwrap().returns.len(), 1);
}

#[tokio::test]
async fn anything_failing_leaves_the_link_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let exp = START + 3600;

    // No relay set up (today's production).
    let none: Option<&Setup<FakeRelay>> = None;
    assert_eq!(
        attach(none, dir.path(), "a", &link(), exp, START).await,
        link()
    );
    // Curator hands out no passes.
    fake.set_passes_off(true);
    assert_eq!(
        attach(Some(&s), dir.path(), "b", &link(), exp, START).await,
        link()
    );
    fake.set_passes_off(false);
    // Relay down.
    fake.set_off(true);
    assert_eq!(
        attach(Some(&s), dir.path(), "c", &link(), exp, START).await,
        link()
    );
    fake.set_off(false);
    // No fragment, a kind the page can't return, a lifetime over 24 h, a
    // link that already carries r.
    assert_eq!(
        attach(Some(&s), dir.path(), "d", PAGE, exp, START).await,
        PAGE
    );
    let other = format!("{PAGE}#v=1&kind=transfer&to=x");
    assert_eq!(
        attach(Some(&s), dir.path(), "e", &other, exp, START).await,
        other
    );
    let long = START + 86_401;
    assert_eq!(
        attach(Some(&s), dir.path(), "f", &link(), long, START).await,
        link()
    );
    let with_r = format!("{}&r={}", link(), "A".repeat(43));
    assert_eq!(
        attach(Some(&s), dir.path(), "g", &with_r, exp, START).await,
        with_r
    );

    assert!(read(dir.path()).unwrap().returns.is_empty());
}

#[tokio::test]
async fn a_damaged_store_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
    let out = attach(Some(&s), dir.path(), "a", &link(), START + 3600, START).await;
    assert_eq!(out, link());
    assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), b"{not json");
    assert!(collect(&s, dir.path(), START).await.is_err());
}

#[tokio::test]
async fn collect_settle_and_close_after_three_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    let frag = fragment(&full).to_string();

    // Nothing yet.
    assert!(
        collect(&s, dir.path(), fake.now())
            .await
            .unwrap()
            .is_empty()
    );

    let body = answer_for(dir.path(), "ref-1", "0xabcd");
    assert_eq!(fake.page_answer(&frag, 1, &body), 201);
    fake.advance(5);
    let got = collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].reference, "ref-1");
    assert_eq!(got[0].answers[0].signature, "0xabcd");
    assert_eq!(row(dir.path(), "ref-1").unwrap().pending.after, 1);
    // The same answer is not handed out twice.
    assert!(
        collect(&s, dir.path(), fake.now())
            .await
            .unwrap()
            .is_empty()
    );

    settle(&s, dir.path(), "ref-1", &Receipt::Received, fake.now())
        .await
        .unwrap();
    assert_eq!(fake.page_receipt(&frag).as_deref(), Some("received"));
    let received_at = fake.now();
    assert_eq!(
        status(dir.path(), "ref-1").unwrap(),
        Some(Status::Received { at: received_at })
    );

    // The page gets 3 minutes to read the receipt.
    fake.advance(179);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(fake.mailbox_count(), 1);
    assert!(row(dir.path(), "ref-1").is_some());
    fake.advance(1);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(fake.mailbox_count(), 0);
    assert_eq!(status(dir.path(), "ref-1").unwrap(), None);
}

#[tokio::test]
async fn a_refusal_reaches_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    let body = answer_for(dir.path(), "ref-1", "0xbad");
    fake.page_answer(fragment(&full), 1, &body);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    let refused = Receipt::Refused("not_owner".into());
    settle(&s, dir.path(), "ref-1", &refused, fake.now())
        .await
        .unwrap();
    assert_eq!(
        fake.page_receipt(fragment(&full)).as_deref(),
        Some("refused: not_owner")
    );
    // Settling twice writes nothing new.
    settle(&s, dir.path(), "ref-1", &Receipt::Received, fake.now())
        .await
        .unwrap();
    assert_eq!(
        fake.page_receipt(fragment(&full)).as_deref(),
        Some("refused: not_owner")
    );
}

#[tokio::test]
async fn several_answers_come_back_in_order_for_the_caller_to_pick() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    for (seq, sig) in [(1, "0x01"), (2, "0x02")] {
        let body = answer_for(dir.path(), "ref-1", sig);
        assert_eq!(fake.page_answer(fragment(&full), seq, &body), 201);
    }
    let got = collect(&s, dir.path(), fake.now()).await.unwrap();
    let sigs: Vec<_> = got[0]
        .answers
        .iter()
        .map(|a| a.signature.as_str())
        .collect();
    assert_eq!(sigs, ["0x01", "0x02"]);
}

#[tokio::test]
async fn a_tampered_answer_is_dropped_and_the_row_stays() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    let body = answer_for(dir.path(), "ref-1", "0xabcd");
    fake.page_answer(fragment(&full), 1, &body);
    fake.set_tamper(Tamper::FlipByte);
    assert!(
        collect(&s, dir.path(), fake.now())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(row(dir.path(), "ref-1").is_some());
}

#[tokio::test]
async fn an_answer_for_another_link_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let a = attached(&fake, &s, dir.path(), "ref-a").await;
    let other = format!("{PAGE}#v=1&kind=message&text=SGk");
    let b = attach(Some(&s), dir.path(), "ref-b", &other, START + 3600, START).await;
    // The page for b writes an answer that names a's request.
    let body = answer_for(dir.path(), "ref-a", "0xabcd");
    assert_eq!(fake.page_answer(fragment(&b), 1, &body), 201);
    let got = collect(&s, dir.path(), fake.now()).await.unwrap();
    assert!(got.is_empty(), "{got:?}");
    let _ = a;
}

#[tokio::test]
async fn relay_down_keeps_every_row_for_the_next_wake() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    attached(&fake, &s, dir.path(), "ref-1").await;
    let before = read(dir.path()).unwrap().returns;
    fake.set_off(true);
    assert!(
        collect(&s, dir.path(), fake.now())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(read(dir.path()).unwrap().returns, before);
}

#[tokio::test]
async fn expired_and_gone_returns_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    attached(&fake, &s, dir.path(), "expires").await;
    fake.advance(3600);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(row(dir.path(), "expires"), None);

    attached(&fake, &s, dir.path(), "gone").await;
    fake.set_off(true);
    fake.set_off(false); // a relay restart loses its mailboxes
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(row(dir.path(), "gone"), None);
}

#[tokio::test]
async fn an_answered_row_past_expiry_is_dropped_even_if_close_fails() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    let body = answer_for(dir.path(), "ref-1", "0xabcd");
    fake.page_answer(fragment(&full), 1, &body);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    settle(&s, dir.path(), "ref-1", &Receipt::Received, fake.now())
        .await
        .unwrap();
    fake.set_off(true);
    fake.advance(3600);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(row(dir.path(), "ref-1"), None);
}

#[tokio::test]
async fn forget_and_settle_for_unknown_references_do_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    settle(&s, dir.path(), "nope", &Receipt::Received, START)
        .await
        .unwrap();
    forget(dir.path(), "nope").unwrap();
    attached(&fake, &s, dir.path(), "ref-1").await;
    forget(dir.path(), "ref-1").unwrap();
    assert_eq!(status(dir.path(), "ref-1").unwrap(), None);
}

#[tokio::test]
async fn one_pass_serves_several_links() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    for i in 0..3 {
        attached(&fake, &s, dir.path(), &format!("ref-{i}")).await;
    }
    assert_eq!(fake.passes_issued(), 1);
    assert_eq!(read(dir.path()).unwrap().returns.len(), 3);
}

#[tokio::test]
async fn a_collected_answer_is_kept_until_it_is_settled() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    assert!(!any_open(dir.path()));
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    assert!(any_open(dir.path()));
    let frag = fragment(&full).to_string();
    assert_eq!(returned(dir.path(), "ref-1").unwrap(), None);

    let body = answer_for(dir.path(), "ref-1", "0xabcd");
    assert_eq!(fake.page_answer(&frag, 1, &body), 201);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    // Kept in the same write that moved the cursor on, so a crash between
    // collect and the check loses nothing.
    let kept = returned(dir.path(), "ref-1").unwrap().unwrap();
    assert_eq!(kept.signature, "0xabcd");
    assert_eq!(row(dir.path(), "ref-1").unwrap().pending.after, 1);
    // A second collect does not add it twice.
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(row(dir.path(), "ref-1").unwrap().answers.len(), 1);

    settle(&s, dir.path(), "ref-1", &Receipt::Received, fake.now())
        .await
        .unwrap();
    assert_eq!(returned(dir.path(), "ref-1").unwrap(), None);
    assert!(row(dir.path(), "ref-1").unwrap().answers.is_empty());
}

#[tokio::test]
async fn settling_with_the_relay_down_still_drops_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "ref-1").await;
    let body = answer_for(dir.path(), "ref-1", "0xabcd");
    fake.page_answer(fragment(&full), 1, &body);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    fake.set_off(true);
    settle(&s, dir.path(), "ref-1", &Receipt::Received, fake.now())
        .await
        .unwrap();
    // Decided here: never offered for a second check.
    assert_eq!(returned(dir.path(), "ref-1").unwrap(), None);
}

#[test]
fn a_failed_save_leaves_no_partial_copy() {
    let dir = tempfile::tempdir().unwrap();
    // The store's own path is a non-empty directory: the rename fails.
    std::fs::create_dir(path(dir.path())).unwrap();
    std::fs::write(path(dir.path()).join("x"), b"x").unwrap();
    assert!(write(dir.path(), &Store::default()).is_err());
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

fn answer(seq: u32, sig: &str) -> Answer {
    Answer {
        seq,
        kind: "message".into(),
        signature: sig.into(),
        signer_address: None,
    }
}

#[tokio::test]
async fn kept_answers_are_unique_by_seq_and_capped() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    attached(&fake, &s, dir.path(), "ref-1").await;
    let mut r = row(dir.path(), "ref-1").unwrap();
    keep(&mut r, &[answer(2, "0x02"), answer(1, "0x01")]);
    keep(&mut r, &[answer(2, "0xdup"), answer(3, "0x03")]);
    let seqs: Vec<_> = r.answers.iter().map(|k| k.seq).collect();
    assert_eq!(seqs, [1, 2, 3], "sorted, a repeated seq kept once");
    assert_eq!(r.answers[1].signature, "0x02", "the first copy stays");
    let many: Vec<_> = (4..=9).map(|n| answer(n, "0x09")).collect();
    keep(&mut r, &many);
    assert_eq!(r.answers.len(), MAX_ANSWERS as usize);
}

#[tokio::test]
async fn a_refused_answer_is_dropped_and_the_next_one_is_offered() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    let full = attached(&fake, &s, dir.path(), "proposal:p1/s1").await;
    for (seq, sig) in [(1, "0x0bad"), (2, "0x900d")] {
        let body = answer_for(dir.path(), "proposal:p1/s1", sig);
        assert_eq!(fake.page_answer(fragment(&full), seq, &body), 201);
    }
    collect(&s, dir.path(), fake.now()).await.unwrap();
    assert_eq!(
        waiting(dir.path(), "proposal:").unwrap(),
        ["proposal:p1/s1"]
    );
    assert!(waiting(dir.path(), "chat:").unwrap().is_empty());
    let first = returned(dir.path(), "proposal:p1/s1").unwrap().unwrap();
    assert_eq!(first.signature, "0x0bad");
    drop_answer(dir.path(), "proposal:p1/s1", first.seq).unwrap();
    let next = returned(dir.path(), "proposal:p1/s1").unwrap().unwrap();
    assert_eq!(next.signature, "0x900d");
    drop_answer(dir.path(), "proposal:p1/s1", next.seq).unwrap();
    assert!(waiting(dir.path(), "proposal:").unwrap().is_empty());
    // Unknown references and seqs change nothing.
    drop_answer(dir.path(), "proposal:none/x", 1).unwrap();
}

#[tokio::test]
async fn latest_reports_sent_then_received_for_a_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::new(START);
    let s = setup(&fake);
    assert_eq!(latest(dir.path(), "proposal:p1/").unwrap(), None);
    let full = attached(&fake, &s, dir.path(), "proposal:p1/s1").await;
    let Some((reference, Status::Sent { .. })) = latest(dir.path(), "proposal:p1/").unwrap() else {
        panic!("sent expected");
    };
    assert_eq!(reference, "proposal:p1/s1");
    assert_eq!(latest(dir.path(), "proposal:p2/").unwrap(), None);
    let body = answer_for(dir.path(), "proposal:p1/s1", "0xabcd");
    fake.page_answer(fragment(&full), 1, &body);
    collect(&s, dir.path(), fake.now()).await.unwrap();
    settle(
        &s,
        dir.path(),
        "proposal:p1/s1",
        &Receipt::Received,
        fake.now(),
    )
    .await
    .unwrap();
    assert!(matches!(
        latest(dir.path(), "proposal:p1/").unwrap(),
        Some((_, Status::Received { .. }))
    ));
}
