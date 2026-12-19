//! The lifecycle against the fake relay, and the protocol's behaviour tests
//! (1.7) that concern Orbit's side.

use crate::relay::client::Refusal;
use crate::relay::fake::{FakeRelay, Tamper};
use crate::relay::{Client, Error, PassCache, PendingReturn, Receipt};

const START: u64 = 1_800_000_000;
const REQ: &str =
    "#v=1&kind=message&text=VGhpcyBpcyBhIHRlc3QgbWVzc2FnZSwgbG9uZ2VyIHRoYW4gMzIgYnl0ZXM";
const KEY: &str = "dlk_test_only";

fn answer(p: &PendingReturn, sig: &str) -> Vec<u8> {
    format!(
        r#"{{"v":1,"kind":"{}","request_hash":"{}","signature":"{sig}","signer_address":null}}"#,
        p.kind, p.request_hash
    )
    .into_bytes()
}

async fn opened(fake: &FakeRelay) -> (Client<FakeRelay>, PendingReturn, String) {
    let c = Client::new(fake.clone(), "https://relay.test", "https://curator.test").unwrap();
    let (p, link) = PendingReturn::new(REQ, fake.now() + 3600, fake.now()).unwrap();
    let mut cache = PassCache::default();
    let pass = c.pass(&mut cache, KEY, fake.now()).await.unwrap();
    c.open(&p, &pass, fake.now()).await.unwrap();
    (c, p, link)
}

#[tokio::test]
async fn full_lifecycle_with_the_three_minute_wait() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    assert!(link.starts_with(REQ) && link.contains("&r="));
    assert_eq!(fake.page_answer(&link, 1, &answer(&p, "0xabcd")), 201);

    let got = c.collect(&mut p, fake.now()).await.unwrap();
    assert_eq!(got.answers.len(), 1);
    assert_eq!(got.answers[0].signature, "0xabcd");
    assert_eq!(got.rejected, 0);
    // nothing new on the next wake
    assert!(
        c.collect(&mut p, fake.now())
            .await
            .unwrap()
            .answers
            .is_empty()
    );

    c.write_receipt(&mut p, &Receipt::Received, fake.now())
        .await
        .unwrap();
    assert_eq!(fake.page_receipt(&link).as_deref(), Some("received"));
    // a second receipt does nothing
    c.write_receipt(&mut p, &Receipt::Refused("x".into()), fake.now())
        .await
        .unwrap();

    // the page must still see the receipt for 3 minutes
    assert_eq!(
        c.close(&p, fake.now()).await,
        Err(Error::TooEarly { at: START + 180 })
    );
    fake.advance(179);
    assert!(matches!(
        c.close(&p, fake.now()).await,
        Err(Error::TooEarly { .. })
    ));
    assert_eq!(fake.page_receipt(&link).as_deref(), Some("received"));
    fake.advance(1);
    c.close(&p, fake.now()).await.unwrap();
    assert_eq!(fake.mailbox_count(), 0, "nothing left after completion");
    c.close(&p, fake.now()).await.unwrap(); // already gone is fine
}

#[tokio::test]
async fn without_a_receipt_it_may_close_at_once() {
    let fake = FakeRelay::new(START);
    let (c, p, _) = opened(&fake).await;
    c.close(&p, fake.now()).await.unwrap();
    assert_eq!(fake.mailbox_count(), 0);
}

#[tokio::test]
async fn a_misbehaving_relay_gets_nothing_accepted() {
    for t in [
        Tamper::FlipByte,
        Tamper::SwapNumbers,
        Tamper::Repeat,
        Tamper::Reorder,
    ] {
        let fake = FakeRelay::new(START);
        let (c, mut p, link) = opened(&fake).await;
        fake.page_answer(&link, 1, &answer(&p, "0x01"));
        fake.page_answer(&link, 2, &answer(&p, "0x02"));
        fake.set_tamper(t);
        let got = c.collect(&mut p, fake.now()).await.unwrap();
        // Nothing is ever accepted under a number it wasn't sealed for.
        for a in &got.answers {
            assert_eq!(a.signature, format!("0x0{}", a.seq), "{t:?}");
        }
        // Changed or swapped bytes never open. A repeat or reorder can only
        // ever deliver a genuine answer under its own number.
        if matches!(t, Tamper::FlipByte | Tamper::SwapNumbers) {
            assert!(got.answers.is_empty(), "{t:?}");
        }
        if t != Tamper::Reorder {
            assert!(got.rejected >= 1, "{t:?}");
        }
    }
}

#[tokio::test]
async fn four_junk_answers_leave_paste_as_the_way() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    for seq in 1..=4 {
        assert_eq!(fake.page_write_raw(&link, seq, vec![seq as u8; 60]), 201);
    }
    assert_eq!(
        fake.page_answer(&link, 4, &answer(&p, "0x01")),
        409,
        "no fifth slot"
    );
    let got = c.collect(&mut p, fake.now()).await.unwrap();
    assert!(got.answers.is_empty());
    assert_eq!(got.rejected, 4);
    // the pending return stays valid for a pasted signature; Orbit's own check
}

#[tokio::test]
async fn junk_first_then_the_real_answer() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    fake.page_write_raw(&link, 1, vec![0; 60]);
    // another link's answer, and one with the wrong kind
    let mut wrong = p.clone();
    wrong.request_hash = "00".repeat(32);
    fake.page_answer(&link, 2, &answer(&wrong, "0x02"));
    fake.page_answer(&link, 3, &answer(&p, "0x03"));
    let got = c.collect(&mut p, fake.now()).await.unwrap();
    assert_eq!(got.answers.iter().map(|a| a.seq).collect::<Vec<_>>(), [3]);
    assert_eq!(got.rejected, 2);
    // Each refusal says why, in order.
    assert_eq!(
        got.refused,
        [
            Refusal {
                seq: Some(1),
                reason: "does_not_decrypt"
            },
            Refusal {
                seq: Some(2),
                reason: "other_request"
            }
        ]
    );
}

/// Row j1's shape: a proxy that drops the number header. Nothing is accepted, the cursor doesn't
/// move, and the refusal names the missing number (so the log says why).
#[tokio::test]
async fn an_answer_without_its_number_is_refused_and_said() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    fake.page_answer(&link, 1, &answer(&p, "0x01"));
    fake.set_tamper(Tamper::DropSeqHeader);
    let got = c.collect(&mut p, fake.now()).await.unwrap();
    assert!(got.answers.is_empty());
    assert_eq!(p.after, 0);
    assert_eq!(
        got.refused,
        [Refusal {
            seq: None,
            reason: "no_sequence_number"
        }]
    );
    // With the header back, the same answer is read.
    fake.set_tamper(Tamper::None);
    let again = c.collect(&mut p, fake.now()).await.unwrap();
    assert_eq!(again.answers.len(), 1);
    assert!(again.refused.is_empty());
}

/// An answer whose JSON isn't byte-for-byte Orbit's encoding is refused as such.
#[tokio::test]
async fn an_answer_in_another_encoding_is_refused_as_not_canonical() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    let reordered = format!(
        r#"{{"kind":"{}","v":1,"request_hash":"{}","signature":"0x01","signer_address":null}}"#,
        p.kind, p.request_hash
    );
    fake.page_answer(&link, 1, reordered.as_bytes());
    let got = c.collect(&mut p, fake.now()).await.unwrap();
    assert!(got.answers.is_empty());
    assert_eq!(got.refused[0].reason, "not_canonical");
}

#[tokio::test]
async fn relay_off_is_an_error_and_the_return_is_kept() {
    let fake = FakeRelay::new(START);
    let (c, mut p, _) = opened(&fake).await;
    fake.set_off(true);
    let before = p.clone();
    assert!(matches!(
        c.collect(&mut p, fake.now()).await,
        Err(Error::Refused { status: 503, .. })
    ));
    assert_eq!(p, before);
}

#[tokio::test]
async fn asleep_past_expiry_the_answer_is_dropped() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    fake.page_answer(&link, 1, &answer(&p, "0x01"));
    fake.advance(3600);
    assert_eq!(c.collect(&mut p, fake.now()).await, Err(Error::Expired));
    assert_eq!(fake.mailbox_count(), 0, "nothing left after expiry");
}

#[tokio::test]
async fn a_relay_restart_reports_gone() {
    let fake = FakeRelay::new(START);
    let (c, mut p, _) = opened(&fake).await;
    fake.set_off(true);
    fake.set_off(false);
    assert!(c.collect(&mut p, fake.now()).await.unwrap().gone);
}

#[tokio::test]
async fn one_pass_serves_five_mailboxes_for_its_ten_minutes() {
    let fake = FakeRelay::new(START);
    let c = Client::new(fake.clone(), "https://relay.test/", "https://curator.test/").unwrap();
    let mut cache = PassCache::default();
    for _ in 0..5 {
        let (p, _) = PendingReturn::new(REQ, fake.now() + 3600, fake.now()).unwrap();
        let pass = c.pass(&mut cache, KEY, fake.now()).await.unwrap();
        c.open(&p, &pass, fake.now()).await.unwrap();
    }
    assert_eq!(fake.passes_issued(), 1);
    let (p, _) = PendingReturn::new(REQ, fake.now() + 3600, fake.now()).unwrap();
    let pass = c.pass(&mut cache, KEY, fake.now()).await.unwrap();
    c.open(&p, &pass, fake.now()).await.unwrap();
    assert_eq!(fake.passes_issued(), 2, "a sixth mailbox needs a new pass");
    // near its end a pass isn't used any more
    fake.advance(600 - 60);
    let (p, _) = PendingReturn::new(REQ, fake.now() + 3600, fake.now()).unwrap();
    let pass = c.pass(&mut cache, KEY, fake.now()).await.unwrap();
    c.open(&p, &pass, fake.now()).await.unwrap();
    assert_eq!(fake.passes_issued(), 3);
}

#[tokio::test]
async fn passes_off_or_used_up_are_told_apart() {
    let fake = FakeRelay::new(START);
    let c = Client::new(fake.clone(), "https://relay.test", "https://curator.test").unwrap();
    fake.set_passes_off(true);
    assert_eq!(c.fetch_pass(KEY).await, Err(Error::PassesOff));
    fake.set_passes_off(false);
    fake.set_pass_cap(0);
    assert_eq!(c.fetch_pass(KEY).await, Err(Error::PassLimit));
}

#[test]
fn requests_are_checked_before_anything_is_sent() {
    let now = START;
    assert_eq!(
        PendingReturn::new("#v=1&kind=setup", now + 60, now).err(),
        Some(Error::Kind)
    );
    assert_eq!(PendingReturn::new(REQ, now, now).err(), Some(Error::Expiry));
    assert_eq!(
        PendingReturn::new(REQ, now + 86_401, now).err(),
        Some(Error::Expiry)
    );
    assert!(PendingReturn::new(REQ, now + 86_400, now).is_ok());
    assert!(matches!(
        PendingReturn::new(&format!("{REQ}&r=x"), now + 60, now),
        Err(Error::Link(_))
    ));
    let (a, la) = PendingReturn::new(REQ, now + 60, now).unwrap();
    let (b, lb) = PendingReturn::new(REQ, now + 60, now).unwrap();
    assert_ne!(la, lb, "a fresh secret per link");
    assert_ne!(a, b);
}

#[tokio::test]
async fn receipt_codes_are_plain() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    for bad in ["", "Has Space", "a/b", &"x".repeat(65)] {
        assert_eq!(
            c.write_receipt(&mut p, &Receipt::Refused(bad.into()), fake.now())
                .await,
            Err(Error::ReceiptCode)
        );
    }
    c.write_receipt(&mut p, &Receipt::Refused("not_owner".into()), fake.now())
        .await
        .unwrap();
    assert_eq!(
        fake.page_receipt(&link).as_deref(),
        Some("refused: not_owner")
    );
}

#[tokio::test]
async fn nothing_identifying_travels_in_urls_and_the_secret_never_leaves() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    fake.page_answer(&link, 1, &answer(&p, "0x01"));
    c.collect(&mut p, fake.now()).await.unwrap();
    c.write_receipt(&mut p, &Receipt::Received, fake.now())
        .await
        .unwrap();
    fake.advance(180);
    c.close(&p, fake.now()).await.unwrap();
    let r = link.rsplit_once("&r=").unwrap().1;
    let reqs = fake.requests();
    assert!(reqs.len() >= 5);
    for q in reqs {
        assert!(
            [
                "https://relay.test/v1/mailbox",
                "https://relay.test/v1/message",
                "https://curator.test/v1/relay-pass"
            ]
            .contains(&q.url.as_str()),
            "{}",
            q.url
        );
        let all = format!("{:?}{}", q.headers, String::from_utf8_lossy(&q.body));
        assert!(!all.contains(r), "the link secret never goes to the relay");
    }
}

#[test]
fn a_pending_return_round_trips_through_its_stored_form() {
    let (p, _) = PendingReturn::new(REQ, START + 60, START).unwrap();
    let s = serde_json::to_string(&p).unwrap();
    assert_eq!(serde_json::from_str::<PendingReturn>(&s).unwrap(), p);
    assert!(serde_json::from_str::<PendingReturn>(&s.replacen('{', r#"{"x":1,"#, 1)).is_err());
}

#[tokio::test]
async fn a_relay_that_rewinds_cannot_hold_orbit_or_replay_an_answer() {
    let fake = FakeRelay::new(START);
    let (c, mut p, link) = opened(&fake).await;
    fake.page_answer(&link, 1, &answer(&p, "0x01"));
    let got = c.collect(&mut p, fake.now()).await.unwrap();
    assert_eq!(got.answers.len(), 1);
    fake.set_tamper(Tamper::Rewind);
    let again = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        c.collect(&mut p, fake.now()),
    )
    .await
    .expect("collect ends")
    .unwrap();
    assert!(again.answers.is_empty(), "answer 1 isn't delivered twice");
    assert_eq!(again.rejected, 1);
    assert_eq!(p.after, 1);
}
