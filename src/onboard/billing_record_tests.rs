//! The newest billing picture, and one plan state in one wording.
use super::*;
use crate::onboard::paid_progress::{Progress, decide, observe};

fn at(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp()
}

fn safe() -> Address {
    Address::repeat_byte(0x2e)
}

const CURATOR: &str = "dialectic";
const ENDPOINT: &str = "https://feed.dialectic.com";

/// The renewal confirmed at 13:41:31, indexed at 13:51:01.
fn renewed() -> Value {
    json!({"safe": safe(), "mode": "onchain", "indexed_as_of": "2026-10-20T13:51:01Z",
        "effective_tier": {"id": "pro", "rank": 2, "paid_rank": 2, "granted_rank": 0},
        "layers": [{"tier": "pro", "rank": 2, "state": "current", "entitled": true,
            "last_payment_at": "2026-10-20T13:41:31Z",
            "next_payment_due": "2026-10-22T13:41:31Z",
            "paid_until": "2026-10-24T13:41:31Z"}]})
}

/// The older answer served again at 14:00:29, indexed at 08:52:07.
fn older_lapsed() -> Value {
    json!({"safe": safe(), "mode": "onchain", "indexed_as_of": "2026-10-20T08:52:07Z",
        "effective_tier": {"id": "free", "rank": 0, "paid_rank": null, "granted_rank": 0},
        "layers": [{"tier": "pro", "rank": 2, "state": "lapsed", "entitled": false,
            "last_payment_at": "2026-10-15T14:13:35Z",
            "next_payment_due": "2026-10-17T14:13:35Z",
            "paid_until": "2026-10-19T14:13:35Z"}]})
}

fn read(dir: &Path, served: Value, now: i64) -> (Value, Option<Value>) {
    newest(dir, safe(), CURATOR, ENDPOINT, served, now)
}

/// A renewal confirmed after a lapse stays current across reads and a
/// restart; the line, the plan block and the access rank agree.
#[test]
fn a_confirmed_renewal_never_falls_back_to_an_older_lapsed_answer() {
    let d = tempfile::tempdir().unwrap();
    let now = at("2026-10-20T14:00:29Z");
    let (first, note) = read(d.path(), renewed(), at("2026-10-20T13:51:03Z"));
    assert_eq!(first, renewed());
    assert!(note.is_none());
    // The older answer, read twice, then after a "restart" (nothing in
    // memory, only the file).
    for _ in 0..2 {
        let (shown, note) = read(d.path(), older_lapsed(), now);
        assert_eq!(shown, renewed(), "the newer answer is kept");
        let note = note.expect("the response says an older answer was ignored");
        assert_eq!(note["served_indexed_as_of"], "2026-10-20T08:52:07Z");
        assert_eq!(note["kept_indexed_as_of"], "2026-10-20T13:51:01Z");
        let words = note["note"].as_str().unwrap();
        assert!(words.contains("older record"), "{words}");
        assert!(!words.contains("indexed_as_of"), "plain words: {words}");
        let b = decide(&shown, safe(), false, None, now);
        assert_eq!(plan_status(&b), "current");
        assert_eq!(plan_block(&b)["tier"], "pro");
        assert!(!b.due(), "no renewal is due, so nothing is charged");
        assert_eq!(
            crate::feed::billing::verified_access_rank(&shown, safe()),
            Some(2),
            "paid feeds are covered"
        );
    }
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), Some(renewed()));
    // The same record whatever spelling of the endpoint a caller holds.
    assert_eq!(
        load(d.path(), safe(), CURATOR, "https://feed.dialectic.com/"),
        Some(renewed())
    );
}

/// A newer answer always wins, lapsed or not: the record only ever moves
/// forward, never back.
#[test]
fn a_newer_answer_replaces_the_kept_one() {
    let d = tempfile::tempdir().unwrap();
    read(d.path(), renewed(), at("2026-10-20T13:51:03Z"));
    let mut later = older_lapsed();
    later["indexed_as_of"] = json!("2026-10-25T00:00:00Z");
    let (shown, note) = read(d.path(), later.clone(), at("2026-10-25T00:00:01Z"));
    assert_eq!(shown, later);
    assert!(note.is_none());
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), Some(later));
}

/// Never invent: the kept answer is preferred only while its own dates
/// hold. Past its `paid_until` the curator's answer passes through.
#[test]
fn a_kept_answer_past_its_own_dates_is_not_preferred() {
    let d = tempfile::tempdir().unwrap();
    read(d.path(), renewed(), at("2026-10-20T13:51:03Z"));
    let (shown, note) = read(d.path(), older_lapsed(), at("2026-10-24T13:41:32Z"));
    assert_eq!(shown, older_lapsed());
    assert!(note.is_none());
}

/// An answer with no index, or bound to another Safe, is never compared
/// and never kept.
#[test]
fn unindexed_or_foreign_answers_pass_through_untouched() {
    let d = tempfile::tempdir().unwrap();
    let now = at("2026-10-20T14:00:29Z");
    read(d.path(), renewed(), now);
    let mut unindexed = older_lapsed();
    unindexed["indexed_as_of"] = Value::Null;
    assert_eq!(read(d.path(), unindexed.clone(), now), (unindexed, None));
    let mut foreign = older_lapsed();
    foreign["safe"] = json!(Address::repeat_byte(9));
    assert_eq!(read(d.path(), foreign.clone(), now), (foreign, None));
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), Some(renewed()));
}

/// A collection response is kept without its `collect` evidence.
#[test]
fn the_kept_picture_carries_no_collection_evidence() {
    let d = tempfile::tempdir().unwrap();
    let mut with_collect = renewed();
    with_collect["collect"] = json!({"outcome": "pulled", "tx_hash": "0x01"});
    read(d.path(), with_collect, at("2026-10-20T13:51:03Z"));
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), Some(renewed()));
}

/// The local payment record is not moved back from `active` by an
/// older answer.
#[test]
fn an_older_answer_does_not_demote_an_active_payment() {
    let mut p = Progress {
        safe: safe(),
        curator: CURATOR.into(),
        endpoint: ENDPOINT.into(),
        tier: "pro".into(),
        confirmation_unix: 1,
        started_unix: at("2026-10-20T13:41:00Z"),
        state: "awaiting_index".into(),
        tx_hash: Some(format!("0x{}", "86".repeat(32))),
        indexed_as_of: None,
        entitled_until: None,
        observed_unix: 0,
        paid_at: None,
        renewal_period: None,
    };
    // `observe` judges entitlement at the real clock; move the dates ahead
    // of it so the renewed period is still running.
    let shift = chrono::Utc::now().timestamp() - at("2026-10-20T14:00:00Z");
    let moved = |mut v: Value| {
        let s = |x: &Value| {
            chrono::DateTime::from_timestamp(at(x.as_str().unwrap()) + shift, 0)
                .unwrap()
                .to_rfc3339()
        };
        v["indexed_as_of"] = json!(s(&v["indexed_as_of"]));
        for k in ["last_payment_at", "next_payment_due", "paid_until"] {
            v["layers"][0][k] = json!(s(&v["layers"][0][k]));
        }
        v
    };
    let (renewed, older) = (moved(renewed()), moved(older_lapsed()));
    observe(&mut p, &renewed);
    assert_eq!(p.state, "active", "{p:?}");
    let (until, indexed) = (p.entitled_until, p.indexed_as_of.clone());
    observe(&mut p, &older);
    assert_eq!(p.state, "active", "{p:?}");
    assert_eq!(p.indexed_as_of, indexed);
    assert_eq!(p.entitled_until, until);
}

/// The one date a person is told is `next_payment_due`, the end of the
/// period paid for. The curator's later `paid_until` is never in a sentence.
#[test]
fn the_status_line_names_only_the_end_of_the_paid_period() {
    let body = json!({"safe": safe(), "indexed_as_of": "2026-10-22T15:33:53Z",
        "effective_tier": {"id": "pro", "rank": 2, "paid_rank": 2, "granted_rank": 0},
        "layers": [{"tier": "pro", "rank": 2, "state": "current", "entitled": true,
            "last_payment_at": "2026-10-21T06:59:45Z",
            "next_payment_due": "2026-10-23T06:59:45Z",
            "paid_until": "2026-10-25T06:59:45Z"}]});
    let now = at("2026-10-22T17:48:32Z");
    let b = decide(&body, safe(), false, None, now);
    assert_eq!(b.status_line(), "Next payment due 23 Oct 2026.");
    let auto = decide(&body, safe(), false, Some(("pro", "0.02")), now);
    assert_eq!(
        auto.status_line(),
        "Next payment due 23 Oct 2026; it renews automatically."
    );
    assert_eq!(
        auto.status_line_with(true),
        "Next payment due 23 Oct 2026. The next renewal needs your approval once."
    );
    // Orbit's own logic keeps the curator's date; it leaves no answer.
    let mut block = plan_block(&b);
    assert_eq!(block["status"], "current");
    assert_eq!(block["paid_until"], "2026-10-25T06:59:45Z");
    assert_eq!(block["next_payment_due"], "2026-10-23T06:59:45Z");
    for_people(&mut block);
    assert!(block.get("paid_until").is_none(), "{block}");
    assert_eq!(block["next_payment_due"], "2026-10-23T06:59:45Z");
    // Past the due date and still on: the payment's date, and nothing later.
    let due = decide(&body, safe(), false, None, at("2026-10-24T00:00:00Z"));
    assert_eq!(
        due.status_line(),
        "Your next payment was due on 23 Oct 2026. Renew to keep your plan."
    );
    let due_auto = decide(
        &body,
        safe(),
        false,
        Some(("pro", "0.02")),
        at("2026-10-24T00:00:00Z"),
    );
    assert_eq!(
        due_auto.status_line(),
        "Your next payment was due on 23 Oct 2026; it renews automatically."
    );
    assert_eq!(
        due_auto.status_line_with(true),
        "Your next payment was due on 23 Oct 2026. This renewal needs your approval."
    );
    assert_eq!(plan_status(&due), "due");
    for line in [
        b.status_line(),
        auto.status_line(),
        auto.status_line_with(true),
        due.status_line(),
        due_auto.status_line(),
        due_auto.status_line_with(true),
    ] {
        let lower = line.to_lowercase();
        assert!(!line.contains("25 Oct"), "{line}");
        assert!(
            !lower.contains("stays on") && !lower.contains("grace"),
            "{line}"
        );
    }
}

/// Nothing a person or their agent reads carries the days after the paid
/// period: the later date and those days' length are removed wherever they
/// sit, and a layer in those days reads `due`. Everything else is untouched.
#[test]
fn no_answer_carries_a_date_later_than_the_paid_period() {
    let answer = json!({
        "status_line": "Your next payment was due on 23 Oct 2026. Renew to keep your plan.",
        "curators": [{
            "plan": {"status": "due", "tier": "pro",
                "paid_until": "2026-10-25T06:59:45Z", "next_payment_due": "2026-10-23T06:59:45Z"},
            "billing": {"layers": [{"tier": "pro", "state": "grace", "entitled": true,
                "last_payment_at": "2026-10-21T06:59:45Z",
                "next_payment_due": "2026-10-23T06:59:45Z",
                "paid_until": "2026-10-25T06:59:45Z",
                "paid_terms": {"period_s": 172800, "grace_s": 172800}}],
                "payment_status": {"state": "grace", "due_by": "2026-10-23T06:59:45Z",
                    "paid_until": "2026-10-25T06:59:45Z"}},
            "payment_progress": {"state": "active", "entitled_until": 1_793_000_000}}],
        "tiers": [{"id": "pro", "period_s": 172800, "grace_s": 172800, "pre_grace_s": 86400}],
    });
    let text = serde_json::to_string_pretty(&answer).unwrap();
    let shown = for_people_text(&text).expect("it carried them");
    for gone in [
        "paid_until",
        "grace_s",
        "pre_grace_s",
        "entitled_until",
        "grace",
        "25 Oct",
        "2026-10-25",
    ] {
        assert!(!shown.to_lowercase().contains(gone), "{gone}: {shown}");
    }
    let v: Value = serde_json::from_str(&shown).unwrap();
    let layer = &v["curators"][0]["billing"]["layers"][0];
    assert_eq!(layer["state"], "due");
    assert_eq!(layer["next_payment_due"], "2026-10-23T06:59:45Z");
    assert_eq!(layer["last_payment_at"], "2026-10-21T06:59:45Z");
    assert_eq!(layer["paid_terms"]["period_s"], 172800);
    assert_eq!(
        v["curators"][0]["billing"]["payment_status"]["state"],
        "due"
    );
    assert_eq!(v["curators"][0]["plan"]["status"], "due");
    assert_eq!(v["curators"][0]["payment_progress"]["state"], "active");
    assert_eq!(v["tiers"][0]["period_s"], 172800);
    assert_eq!(v["status_line"], answer["status_line"]);
    // An answer that carries none of it is left exactly as written.
    assert_eq!(for_people_text("{\n  \"state\": \"current\"\n}"), None);
    assert_eq!(for_people_text("Graceful words, not JSON"), None);
    // A current or lapsed layer keeps its state.
    let mut plain = json!({"layers": [{"state": "current"}, {"state": "lapsed"}]});
    for_people(&mut plain);
    assert_eq!(
        plain,
        json!({"layers": [{"state": "current"}, {"state": "lapsed"}]})
    );
}

/// The quote's plan status is billing's, and an expired quote review
/// is the quote's state, not the plan's.
#[test]
fn the_quote_reads_the_plan_from_the_billing_answer() {
    let billing = json!({"curators": [{"curator": "dialectic", "read": "reported",
        "status_line": "Next payment due 23 Oct 2026.",
        "plan": {"status": "current", "tier": "pro",
            "paid_until": "2026-10-25T06:59:45Z", "next_payment_due": "2026-10-23T06:59:45Z"}}]});
    let plan = plan_for_quote(Some(&billing), Some("dialectic"));
    let expired_review = json!({"confirmed": false, "quote_status": "expired",
        "quote_tier": "pro", "next": "present again"});
    let shown = quote_paid_plan(expired_review, plan);
    assert_eq!(shown["status"], "current");
    assert_eq!(shown["plan_tier"], "pro");
    assert_eq!(shown["quote_status"], "expired");
    assert_eq!(shown["paid_until"], "2026-10-25T06:59:45Z");
    assert_eq!(shown["status_line"], billing["curators"][0]["status_line"]);
    // Never invent: an unconfirmed read is unconfirmed, not free.
    for read in ["refused", "unanswered", "no_key"] {
        let b = json!({"curators": [{"curator": "dialectic", "read": read,
            "status_line": "Orbit couldn't check your plan."}]});
        let p = plan_for_quote(Some(&b), Some("dialectic"));
        assert_eq!(p["status"], "unconfirmed", "{read}");
        assert!(p["tier"].is_null());
    }
    assert_eq!(
        plan_for_quote(None, Some("dialectic"))["status"],
        "unconfirmed"
    );
    assert_eq!(
        plan_for_quote(Some(&json!({"curators": []})), Some("dialectic"))["status"],
        "not_read"
    );
}

/// A kept grant has no end date, so it is never preferred over a
/// served answer, however old that answer's index.
#[test]
fn a_kept_grant_is_never_preferred() {
    let d = tempfile::tempdir().unwrap();
    let now = at("2026-10-20T14:00:29Z");
    let grant = json!({"safe": safe(), "indexed_as_of": "2026-10-20T13:51:01Z",
        "effective_tier": {"id": "pro", "rank": 2, "paid_rank": null, "granted_rank": 2},
        "layers": []});
    assert_eq!(
        crate::feed::billing::verified_access_rank(&grant, safe()),
        Some(2)
    );
    read(d.path(), grant, at("2026-10-20T13:51:03Z"));
    let (shown, note) = read(d.path(), older_lapsed(), now);
    assert_eq!(shown, older_lapsed(), "the served answer decides");
    assert!(note.is_none());
}

/// Every entitled layer must have its own `paid_until` ahead. A
/// pro flag past its date beside a basic layer still running is not kept.
#[test]
fn a_kept_answer_with_any_entitled_layer_past_its_date_is_not_preferred() {
    let d = tempfile::tempdir().unwrap();
    let now = at("2026-10-25T00:00:00Z");
    let mixed = json!({"safe": safe(), "indexed_as_of": "2026-10-20T13:51:01Z",
        "effective_tier": {"id": "pro", "rank": 2, "paid_rank": 2, "granted_rank": 0},
        "layers": [
            {"tier": "basic", "rank": 1, "state": "current", "entitled": true,
             "last_payment_at": "2026-10-20T13:41:31Z", "next_payment_due": "2026-10-28T13:41:31Z",
             "paid_until": "2026-10-30T13:41:31Z"},
            {"tier": "pro", "rank": 2, "state": "current", "entitled": true,
             "last_payment_at": "2026-10-20T13:41:31Z", "next_payment_due": "2026-10-22T13:41:31Z",
             "paid_until": "2026-10-24T13:41:31Z"}]});
    read(d.path(), mixed, at("2026-10-20T13:51:03Z"));
    let (shown, note) = read(d.path(), older_lapsed(), now);
    assert_eq!(shown, older_lapsed());
    assert!(note.is_none());
}

/// An index later than this computer's clock is never kept, and
/// a kept record dated in the future is never preferred (it is replaced).
#[test]
fn an_answer_indexed_in_the_future_is_never_kept_or_preferred() {
    let d = tempfile::tempdir().unwrap();
    let now = at("2026-10-20T14:00:29Z");
    let mut future = renewed();
    future["indexed_as_of"] = json!("2100-01-01T00:00:00Z");
    future["layers"][0]["paid_until"] = json!("2100-02-01T00:00:00Z");
    assert_eq!(read(d.path(), future.clone(), now), (future.clone(), None));
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), None, "not kept");
    // A future-dated record already on disk (a skewed curator, or an edit).
    keep(&path(d.path(), safe(), CURATOR, ENDPOINT), &future);
    let (shown, note) = read(d.path(), older_lapsed(), now);
    assert_eq!(shown, older_lapsed(), "the future record is not preferred");
    assert!(note.is_none());
    assert_eq!(
        load(d.path(), safe(), CURATOR, ENDPOINT),
        Some(older_lapsed()),
        "and it is replaced by the honest answer"
    );
}

/// While another read holds the record's lock, this read writes
/// nothing, so it cannot overwrite a newer answer that read is keeping.
#[test]
fn a_read_that_cannot_take_the_lock_writes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let held = lock(&path(d.path(), safe(), CURATOR, ENDPOINT)).expect("first holder");
    let (shown, _) = read(d.path(), renewed(), at("2026-10-20T13:51:03Z"));
    assert_eq!(shown, renewed());
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), None);
    drop(held);
    read(d.path(), renewed(), at("2026-10-20T13:51:03Z"));
    assert_eq!(load(d.path(), safe(), CURATOR, ENDPOINT), Some(renewed()));
}

/// A granted tier (and optionally a paid pro layer in `state`) as the curator
/// reports it; the grant source is `source`.
#[cfg(feature = "write")]
fn with_grant(pro_state: Option<&str>, source: &str) -> Value {
    let paid = pro_state.is_some();
    json!({"safe": safe(), "mode": "onchain", "indexed_as_of": "2026-10-20T13:51:01Z",
        "effective_tier": {"id": if pro_state == Some("current") { "pro" } else { "basic" },
            "rank": if pro_state == Some("current") { 2 } else { 1 },
            "paid_rank": if pro_state == Some("current") { json!(2) } else { Value::Null },
            "granted_rank": 1, "grant_source": source, "grant_until": null},
        "layers": if paid { json!([{"tier": "pro", "rank": 2, "state": pro_state.unwrap(),
            "entitled": pro_state == Some("current"),
            "last_payment_at": "2026-10-20T13:41:31Z",
            "next_payment_due": "2026-10-22T13:41:31Z",
            "paid_until": "2026-10-24T13:41:31Z"}]) } else { json!([]) }})
}

#[cfg(feature = "write")]
fn words_for(body: &Value, now: &str) -> (Value, Value) {
    let b = decide(body, safe(), false, None, at(now));
    let block = plan_block(&b);
    let status = json!({"curators": [{"plan": block, "status_line": b.status_line()}]});
    (block, crate::owner::rules_read::billing(&status, &[]))
}

#[cfg(feature = "write")]
#[test]
fn a_granted_access_code_basic_is_basic_from_your_access_code() {
    let (block, words) = words_for(&with_grant(None, "access_code"), "2026-10-21T00:00:00Z");
    assert_eq!(block["status"], "granted");
    assert_eq!(block["tier"], "basic");
    assert_eq!(block["next_payment_due"], Value::Null);
    assert_eq!(words["plan"], "Basic");
    assert_eq!(words["state_words"], "From your access code");
    let status = json!({"curators": [{"plan": block}]});
    let current = crate::owner::rules_read::current_plan(&status);
    assert_eq!(current["tier"], "basic");
    assert_eq!(current["state_words"], "From your access code");
}

#[cfg(feature = "write")]
#[test]
fn another_grant_stays_included_for_you_and_never_a_renewal() {
    let (block, words) = words_for(&with_grant(None, "curator"), "2026-10-21T00:00:00Z");
    assert_eq!(block["tier"], "basic");
    assert_eq!(words["state_words"], "Included for you");
    let b = decide(&with_grant(None, "curator"), safe(), false, None, 0);
    assert!(!b.due());
    assert_eq!(b.next(), "No action needed yet.");
    // An id that disagrees with the granted rank is not trusted.
    let mut odd = with_grant(None, "access_code");
    odd["effective_tier"]["id"] = json!("pro");
    let (block, words) = words_for(&odd, "2026-10-21T00:00:00Z");
    assert_eq!(block["tier"], Value::Null);
    assert_eq!(words["plan"], "Included");
}

#[cfg(feature = "write")]
#[test]
fn paid_pro_beats_a_granted_basic() {
    let (block, words) = words_for(
        &with_grant(Some("current"), "access_code"),
        "2026-10-21T00:00:00Z",
    );
    assert_eq!(block["tier"], "pro");
    assert_eq!(words["plan"], "Pro");
    assert_eq!(words["state_words"], "Paid and active");
}

#[cfg(feature = "write")]
#[test]
fn a_lapsed_pro_with_a_granted_basic_is_basic_with_only_the_lapse_wording() {
    let body = with_grant(Some("lapsed"), "access_code");
    let b = decide(&body, safe(), false, None, at("2026-11-21T00:00:00Z"));
    let (block, words) = words_for(&body, "2026-11-21T00:00:00Z");
    assert_eq!(block["status"], "granted");
    assert_eq!(block["tier"], "basic");
    assert_eq!(block["grant_source"], "access_code");
    assert_eq!(block["ended_paid_tier"], "pro");
    assert_eq!(block["paid_until"], Value::Null);
    assert_eq!(words["plan"], "Basic");
    assert_eq!(words["state"], "granted");
    assert_eq!(words["state_words"], "From your access code");
    assert_eq!(words["ended_paid_tier"], "pro");
    assert_eq!(
        words["status_line"],
        "Your paid plan has ended. Renew to get paid access back."
    );
    let status = json!({"curators": [{"plan": block}]});
    let current = crate::owner::rules_read::current_plan(&status);
    assert_eq!(current["tier"], "basic");
    assert_eq!(current["state"], "granted");
    assert_eq!(current["ended_paid_tier"], "pro");
    // Absent otherwise: a plain grant, paid Pro, and an ended paid Basic.
    let (plain, pw) = words_for(&with_grant(None, "access_code"), "2026-10-21T00:00:00Z");
    assert!(plain.get("ended_paid_tier").is_none() && pw.get("ended_paid_tier").is_none());
    let (paid, _) = words_for(
        &with_grant(Some("current"), "access_code"),
        "2026-10-21T00:00:00Z",
    );
    assert!(paid.get("ended_paid_tier").is_none());
    let mut ended = with_grant(Some("lapsed"), "access_code");
    ended["effective_tier"] = json!({"id":"free","rank":0,"paid_rank":null,"granted_rank":0});
    ended["layers"][0]["tier"] = json!("basic");
    ended["layers"][0]["rank"] = json!(1);
    let (eb, ew) = words_for(&ended, "2026-11-21T00:00:00Z");
    assert_eq!(eb["status"], "ended");
    assert!(eb.get("ended_paid_tier").is_none() && ew.get("ended_paid_tier").is_none());
    assert!(
        crate::owner::rules_read::current_plan(&json!({"curators":[{"plan": eb}]}))
            .get("ended_paid_tier")
            .is_none()
    );
    assert_eq!(
        b.status_line(),
        "Your paid plan has ended. Renew to get paid access back."
    );
}
