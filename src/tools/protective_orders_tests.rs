//! The protective-order flow against a fake exchange.
use super::*;
use crate::hl_exchange::ExchangeOutcome;
use crate::packages::{ProtectiveKind, ProtectiveOrders};
use crate::reads::hypercore::ExtraAgent;
use alloy::primitives::Address;
use serde_json::{Value, json};
use std::str::FromStr as _;
use std::sync::Mutex;

const NOW: u64 = 1_700_000_000_000;

fn key() -> alloy::signers::local::PrivateKeySigner {
    alloy::signers::local::PrivateKeySigner::from_str(
        "0x1111111111111111111111111111111111111111111111111111111111111111",
    )
    .unwrap()
}
fn operator() -> Address {
    alloy::signers::Signer::address(&key())
}
fn safe() -> Address {
    Address::repeat_byte(0x5a)
}

type Script<T> = Mutex<Vec<Result<T, &'static str>>>;

/// Answers in order; the last one repeats.
fn next<T: Clone>(script: &Script<T>) -> Result<T, &'static str> {
    let mut s = script.lock().unwrap();
    if s.len() > 1 {
        s.remove(0)
    } else {
        s[0].clone()
    }
}

/// A scripted Hyperliquid. Reads answer from the fields; every submitted
/// body is kept, and `on_submit` decides what the book looks like after it.
struct Fake {
    agents: Result<Vec<ExtraAgent>, &'static str>,
    positions: Script<Option<String>>,
    market: Script<Option<MarketFacts>>,
    book: Mutex<Vec<OpenRow>>,
    submitted: Mutex<Vec<Value>>,
    reply: Mutex<Vec<Result<ExchangeOutcome, String>>>,
    /// Applied to the book on every `ok` submit.
    on_submit: Box<dyn Fn(&Value, &mut Vec<OpenRow>) + Send + Sync>,
    /// Once anything was submitted, every book read fails.
    book_unreadable_after_submit: std::sync::atomic::AtomicBool,
    /// Yield inside submit, so two concurrent confirms can interleave.
    yield_in_submit: bool,
    /// Every dex a book read named, in order.
    dexes_read: Mutex<Vec<String>>,
    /// Rows that land on the book just before the given (1-based) book read: another pass's send
    /// arriving between two reads of this one.
    lands_on_read: Mutex<Vec<(usize, OpenRow)>>,
    /// `orderStatus` answers for an entry, in order (the last repeats).
    entry: Script<Option<crate::tools::perp_stops::EntryStatus>>,
    /// The position's average entry price.
    entry_px: Mutex<String>,
    /// Average entry prices for successive position reads, before `entry_px` (a read that lags
    /// the fill shows the old average first).
    entry_px_reads: Mutex<Vec<String>>,
}

fn registered() -> Vec<ExtraAgent> {
    vec![ExtraAgent {
        address: operator(),
        name: "orbit".into(),
        valid_until_ms: Some(NOW + 1_000_000),
        expiry_unreadable: false,
    }]
}

fn hype(mark: &str) -> MarketFacts {
    MarketFacts {
        coin: "HYPE".into(),
        asset: 159,
        sz_decimals: 2,
        mark: WireDecimal::parse(mark).unwrap(),
    }
}

fn ok() -> Result<ExchangeOutcome, String> {
    Ok(ExchangeOutcome {
        status: "ok",
        reason: None,
        raw: json!({"status":"ok","response":{"type":"order","data":{"statuses":[{"resting":{"oid":1}}]}}}),
    })
}

fn row(oid: u64, kind: Option<ProtectiveKind>, trigger: &str) -> OpenRow {
    OpenRow {
        oid,
        coin: "HYPE".into(),
        is_buy: false,
        kind,
        trigger_px: Some(WireDecimal::parse(trigger).unwrap()),
        reduce_only: true,
        is_trigger: true,
        size: "2.5".into(),
        order_type: match kind {
            Some(ProtectiveKind::StopLoss) => "Stop Market".into(),
            Some(ProtectiveKind::TakeProfit) => "Take Profit Market".into(),
            None => "Limit".into(),
        },
        placed_ms: Some(NOW - 60_000),
        cloid: None,
    }
}
fn resting_stop(oid: u64) -> OpenRow {
    row(oid, Some(ProtectiveKind::StopLoss), "35")
}
fn resting_tp(oid: u64) -> OpenRow {
    row(oid, Some(ProtectiveKind::TakeProfit), "60")
}

/// The exchange as it should behave: placed orders rest, cancels remove.
fn honest() -> Box<dyn Fn(&Value, &mut Vec<OpenRow>) + Send + Sync> {
    Box::new(|body, book| {
        let action = &body["action"];
        match action["type"].as_str() {
            Some("order") => {
                for o in action["orders"].as_array().unwrap() {
                    let next = 1000 + book.len() as u64 + 1;
                    let tpsl = o["t"]["trigger"]["tpsl"].as_str().unwrap();
                    let px = o["t"]["trigger"]["triggerPx"].as_str().unwrap();
                    // The exchange echoes "38.0" for "38".
                    let echoed = if px.contains('.') {
                        format!("{px}0")
                    } else {
                        format!("{px}.0")
                    };
                    let mut r = row(
                        next,
                        Some(if tpsl == "sl" {
                            ProtectiveKind::StopLoss
                        } else {
                            ProtectiveKind::TakeProfit
                        }),
                        &echoed,
                    );
                    r.is_buy = o["b"].as_bool().unwrap();
                    r.size = o["s"].as_str().unwrap().into();
                    r.placed_ms = Some(NOW);
                    r.cloid = o["c"].as_str().map(str::to_owned);
                    book.push(r);
                }
            }
            Some("cancel") => {
                let gone: Vec<u64> = action["cancels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c["o"].as_u64().unwrap())
                    .collect();
                book.retain(|r| !gone.contains(&r.oid));
            }
            _ => panic!("unexpected action"),
        }
    })
}

impl Fake {
    fn long(size: &str, mark: &str) -> Self {
        Self {
            agents: Ok(registered()),
            positions: Mutex::new(vec![Ok(Some(size.into()))]),
            market: Mutex::new(vec![Ok(Some(hype(mark)))]),
            book: Mutex::new(vec![]),
            submitted: Mutex::new(vec![]),
            reply: Mutex::new(vec![]),
            on_submit: honest(),
            book_unreadable_after_submit: std::sync::atomic::AtomicBool::new(false),
            yield_in_submit: false,
            dexes_read: Mutex::new(vec![]),
            lands_on_read: Mutex::new(vec![]),
            entry: Mutex::new(vec![Ok(None)]),
            entry_px: Mutex::new("40".into()),
            entry_px_reads: Mutex::new(vec![]),
        }
    }
    fn submitted(&self) -> Vec<Value> {
        self.submitted.lock().unwrap().clone()
    }
    fn orders_sent(&self) -> usize {
        self.submitted()
            .iter()
            .filter(|b| b["action"]["type"] == "order")
            .count()
    }
}

impl Venue for Fake {
    async fn agents(&self) -> Result<Vec<ExtraAgent>, &'static str> {
        self.agents.clone()
    }
    async fn position(&self, _coin: &str) -> Result<Option<String>, &'static str> {
        next(&self.positions)
    }
    async fn market(&self, coin: &str) -> Result<Option<MarketFacts>, &'static str> {
        next(&self.market).map(|m| m.filter(|m| m.coin == coin))
    }
    async fn open_orders(&self, dex: &str) -> Result<Vec<OpenRow>, &'static str> {
        let reads = {
            let mut d = self.dexes_read.lock().unwrap();
            d.push(dex.to_owned());
            d.len()
        };
        let landing: Vec<OpenRow> = {
            let mut l = self.lands_on_read.lock().unwrap();
            let (now, later): (Vec<_>, Vec<_>) = l.drain(..).partition(|(n, _)| *n == reads);
            *l = later;
            now.into_iter().map(|(_, r)| r).collect()
        };
        self.book.lock().unwrap().extend(landing);
        if self
            .book_unreadable_after_submit
            .load(std::sync::atomic::Ordering::SeqCst)
            && !self.submitted.lock().unwrap().is_empty()
        {
            return Err("busy");
        }
        // Like Hyperliquid: a dex's read lists only that dex's orders.
        Ok(self
            .book
            .lock()
            .unwrap()
            .iter()
            .filter(|r| dex_of_coin(&r.coin) == dex)
            .cloned()
            .collect())
    }
    async fn dex_names(&self) -> Result<Vec<String>, &'static str> {
        Ok(vec![String::new(), "xyz".into()])
    }
    async fn submit(&self, body: &Value) -> Result<ExchangeOutcome, String> {
        self.submitted.lock().unwrap().push(body.clone());
        if self.yield_in_submit {
            tokio::task::yield_now().await;
        }
        let reply = {
            let mut r = self.reply.lock().unwrap();
            if r.is_empty() { ok() } else { r.remove(0) }
        };
        if matches!(&reply, Ok(o) if o.status == "ok") {
            (self.on_submit)(body, &mut self.book.lock().unwrap());
        }
        reply
    }
    async fn settle(&self) {}
}

impl crate::tools::perp_stops::FillReads for Fake {
    async fn entry(
        &self,
        _cloid: &str,
    ) -> Result<Option<crate::tools::perp_stops::EntryStatus>, &'static str> {
        next(&self.entry)
    }
    async fn position_with_entry(
        &self,
        _coin: &str,
    ) -> Result<Option<(String, WireDecimal)>, &'static str> {
        let first = {
            let mut reads = self.entry_px_reads.lock().unwrap();
            (!reads.is_empty()).then(|| reads.remove(0))
        };
        let px =
            WireDecimal::parse(&first.unwrap_or_else(|| self.entry_px.lock().unwrap().clone()))
                .unwrap();
        next(&self.positions).map(|p| p.map(|s| (s, px)))
    }
}

fn declared(slippage: Option<u32>) -> Result<Option<ProtectiveOrders>, &'static str> {
    Ok(Some(ProtectiveOrders {
        kinds: vec!["tp".into(), "sl".into()],
        reduce_only: true,
        grouping: "positionTpsl".into(),
        market_slippage_bps: slippage,
        unlisted_market_slippage_bps: None,
    }))
}

fn open_gates() -> Result<(), Refusal> {
    Ok(())
}
fn clock() -> u64 {
    NOW
}

fn authority<'a>(
    declared: Result<Option<ProtectiveOrders>, &'static str>,
    gates: &'a (dyn Fn() -> Result<(), Refusal> + Send + Sync),
) -> Authority<'a> {
    Authority {
        account: safe(),
        chain_id: 999,
        declared,
        covered_assets: vec![0, 1, 159],
        listed_assets: vec![0, 1, 159],
        operator: operator(),
        gates,
        now: &clock,
        owner_stop_slippage_bps: None,
        pause: Asks::Nobody,
    }
}

fn request(sl: Option<&str>, tp: Option<&str>) -> Request {
    Request {
        market: "HYPE".into(),
        stop_loss: sl.map(str::to_owned),
        take_profit: tp.map(str::to_owned),
        stop_market_slippage_bps: None,
    }
}

/// One preview, then the confirm carrying its id: the normal path.
async fn confirm(
    venue: &Fake,
    auth: &Authority<'_>,
    req: &Request,
    nonces: &crate::hl_agent::Nonces,
) -> Result<PlaceOutcome, Refusal> {
    let p = preview(venue, auth, req).await?;
    place(venue, auth, req, &p.id, &spent(), &key(), nonces).await
}

async fn cancel_now(
    venue: &Fake,
    auth: &Authority<'_>,
    which: Which,
    nonces: &crate::hl_agent::Nonces,
) -> Result<CancelOutcome, Refusal> {
    let p = cancel_preview(venue, auth, "HYPE", which).await?;
    cancel(venue, auth, "HYPE", which, &p.id, &spent(), &key(), nonces).await
}

/// A fresh record of used previews, in its own temporary directory.
fn spent() -> SpentPreviews {
    let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
    SpentPreviews::at(dir.path().join("spent.json"))
}

fn nonces() -> (tempfile::TempDir, crate::hl_agent::Nonces) {
    let dir = tempfile::tempdir().unwrap();
    let n = crate::hl_agent::Nonces::for_agent(dir.path(), operator());
    (dir, n)
}

// ── the scope's example, end to end ─────────────────────────────────────────

#[tokio::test]
async fn the_owners_sentence_becomes_two_reduce_only_triggers_read_back() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(Some(500)), &open_gates);
    let preview = preview(&venue, &auth, &request(Some("38"), Some("52")))
        .await
        .unwrap();
    assert_eq!(
        preview.in_words,
        "If HYPE falls to $38.00, sell your whole 2.5 HYPE long at market (worst $36.10, 5% past the trigger: the package's suggestion). \
         If it rises to $52.00, sell your whole 2.5 HYPE long at $52.00 or better. \
         If the price moves past $52.00 quickly, it may not fill. \
         These orders can only close this position, never open or add to one."
    );
    assert!(venue.submitted().is_empty(), "a preview sends nothing");

    let (_d, nonces) = nonces();
    let out = confirm(&venue, &auth, &request(Some("38"), Some("52")), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "placed", "{:?}", out.legs);
    assert_eq!(out.oids().len(), 2);
    let sent = venue.submitted();
    assert_eq!(sent.len(), 1);
    for o in sent[0]["action"]["orders"].as_array().unwrap() {
        assert_eq!(o["r"], true);
        assert_eq!(o["b"], false, "a long is protected by sells");
        assert_eq!(o["s"], "2.5");
    }
    assert_eq!(sent[0]["action"]["grouping"], "positionTpsl");
}

// ── the confirm is bound to its preview ───────────────────────────────────────

#[tokio::test]
async fn a_confirm_without_the_previews_id_places_nothing() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    for id in ["", "0xdead", "confirm"] {
        let why = place(
            &venue,
            &auth,
            &request(Some("38"), None),
            id,
            &spent(),
            &key(),
            &nonces,
        )
        .await
        .unwrap_err();
        assert_eq!(why.state, "changed");
        assert_eq!(
            why.sentence,
            "Things changed since the preview, so Orbit did nothing. Preview again to see what it would do now."
        );
    }
    assert!(venue.submitted().is_empty());
    // At the tool's door: without a preview_id the call is the preview.
    assert!(
        serde_json::from_value::<ProtectPositionArgs>(json!({
            "safe": "demo", "expected_safe": format!("{:#x}", Address::ZERO), "expected_chain_id": 999,
            "market": "HYPE", "stop_loss_price": "38", "confirm": true
        }))
        .is_err()
    );
}

#[tokio::test]
async fn a_confirm_whose_prices_differ_from_the_preview_places_nothing() {
    let venue = Fake::long("2.5", "51");
    let auth = authority(declared(None), &open_gates);
    let agreed = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    let (_d, nonces) = nonces();
    // The user agreed to 38; the confirm asks for 50.9 (not crossed at 51).
    let why = place(
        &venue,
        &auth,
        &request(Some("50.9"), None),
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    // Adding a leg the user never saw is a change too.
    let why = place(
        &venue,
        &auth,
        &request(Some("38"), Some("60")),
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn a_position_that_grew_after_the_preview_re_previews_instead_of_placing() {
    let venue = Fake::long("50", "45");
    let auth = authority(declared(None), &open_gates);
    let agreed = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert!(agreed.in_words.contains("your whole 50 HYPE long"));
    *venue.positions.lock().unwrap() = vec![Ok(Some("60".into()))];
    let (_d, nonces) = nonces();
    let why = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    assert!(venue.submitted().is_empty());
    // A fresh preview shows the new size, and confirming it places 60.
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(venue.submitted()[0]["action"]["orders"][0]["s"], "60");
    assert!(out.preview.in_words.contains("60 HYPE"));
}

#[tokio::test]
async fn a_package_slippage_change_after_the_preview_re_previews() {
    let venue = Fake::long("2.5", "45");
    let before = authority(declared(Some(500)), &open_gates);
    let agreed = preview(&venue, &before, &request(Some("38"), None))
        .await
        .unwrap();
    assert!(
        agreed
            .in_words
            .contains("(worst $36.10, 5% past the trigger: the package's suggestion)"),
        "{}",
        agreed.in_words
    );
    let (_d, nonces) = nonces();
    for changed_declaration in [
        declared(Some(300)),
        declared(None),
        // Same orders, different declaration (kinds): still a change.
        Ok(Some(ProtectiveOrders {
            kinds: vec!["sl".into()],
            reduce_only: true,
            grouping: "positionTpsl".into(),
            market_slippage_bps: Some(500),
            unlisted_market_slippage_bps: None,
        })),
    ] {
        let after = authority(changed_declaration, &open_gates);
        let why = place(
            &venue,
            &after,
            &request(Some("38"), None),
            &agreed.id,
            &spent(),
            &key(),
            &nonces,
        )
        .await
        .unwrap_err();
        assert_eq!(why.state, "changed");
    }
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn a_new_resting_stop_after_the_preview_is_never_cancelled_unseen() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(None), &open_gates);
    let agreed = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert!(!agreed.in_words.contains("replaces"));
    // The owner adds a stop in Hyperliquid's own app before confirming.
    venue.book.lock().unwrap().push(resting_stop(7));
    let (_d, nonces) = nonces();
    let why = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    assert!(venue.submitted().is_empty());
    assert_eq!(
        venue.book.lock().unwrap().len(),
        1,
        "their stop is untouched"
    );
}

#[tokio::test]
async fn a_cancel_confirm_never_cancels_an_order_its_preview_did_not_name() {
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_tp(8));
    let auth = authority(Ok(None), &open_gates);
    let agreed = cancel_preview(&venue, &auth, "HYPE", Which::Both)
        .await
        .unwrap();
    assert_eq!(
        agreed.in_words,
        "Cancel your take-profit at $60.00 on HYPE. Your position stays open, without that protection."
    );
    venue.book.lock().unwrap().push(resting_stop(7));
    let (_d, nonces) = nonces();
    let why = cancel(
        &venue,
        &auth,
        "HYPE",
        Which::Both,
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    assert!(venue.submitted().is_empty());
    assert_eq!(venue.book.lock().unwrap().len(), 2);
}

// ── one confirm at a time per account and market ──────────────────────────────

#[tokio::test]
async fn two_concurrent_confirms_for_one_market_send_once_or_serialize() {
    let mut venue = Fake::long("2.5", "45");
    venue.yield_in_submit = true;
    let auth = authority(declared(None), &open_gates);
    let agreed = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    let (_d, nonces) = nonces();
    let req = request(Some("38"), None);
    let signer = key();
    // Separate used-preview records, so this pins the LOCK on its own.
    let (spent_a, spent_b) = (spent(), spent());
    let (a, b) = tokio::join!(
        place(&venue, &auth, &req, &agreed.id, &spent_a, &signer, &nonces),
        place(&venue, &auth, &req, &agreed.id, &spent_b, &signer, &nonces),
    );
    let placed = [&a, &b]
        .iter()
        .filter(|r| matches!(r, Ok(o) if o.state == "placed"))
        .count();
    assert_eq!(placed, 1, "{a:?} {b:?}");
    assert_eq!(
        venue.orders_sent(),
        1,
        "the second confirm saw the first one's order"
    );
    assert!(
        [&a, &b]
            .iter()
            .any(|r| matches!(r, Err(e) if e.state == "changed"))
    );
}

// ── an already-crossed trigger ────────────────────────────────────────────────

#[tokio::test]
async fn a_trigger_that_is_already_crossed_is_refused_with_use_close_instead() {
    let auth = authority(declared(None), &open_gates);
    for (sl, tp) in [
        (Some("45"), None),
        (Some("46"), None),
        (None, Some("45")),
        (None, Some("44.99")),
    ] {
        let venue = Fake::long("2.5", "45");
        let why = preview(&venue, &auth, &request(sl, tp)).await.unwrap_err();
        assert_eq!(why.state, "already_crossed", "{sl:?} {tp:?}");
        assert!(
            why.sentence.contains("use close instead"),
            "{}",
            why.sentence
        );
        assert!(venue.submitted().is_empty());
    }
    let venue = Fake::long("-2.5", "45");
    let why = preview(&venue, &auth, &request(Some("44"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "already_crossed");
    let fine = preview(&venue, &auth, &request(Some("46"), Some("40")))
        .await
        .unwrap();
    assert!(
        fine.in_words
            .contains("If HYPE rises to $46.00, buy back your whole 2.5 HYPE short"),
        "{}",
        fine.in_words
    );
}

/// The mark is read again immediately before the send.
#[tokio::test]
async fn a_mark_that_moves_past_the_trigger_before_the_send_places_nothing() {
    let venue = Fake::long("2.5", "45");
    // preview, the confirm's own preview, then the pre-send read.
    *venue.market.lock().unwrap() = vec![
        Ok(Some(hype("45"))),
        Ok(Some(hype("45"))),
        Ok(Some(hype("37.5"))),
    ];
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    let why = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap_err();
    assert_eq!(why.state, "already_crossed");
    assert!(venue.submitted().is_empty());
}

// ── the worst price ───────────────────────────────────────────────────────────

#[tokio::test]
async fn without_a_curator_allowance_the_stop_sits_at_the_users_own_price() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(None), &open_gates);
    let p = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert_eq!(p.orders[0].worst_price(), None);
    assert!(
        p.in_words.starts_with("If HYPE falls to $38.00, sell your whole 2.5 HYPE long at $38.00 or better. If the price moves past $38.00 quickly, it may not fill."),
        "{}",
        p.in_words
    );
    let packed = p.orders[0].to_pack();
    assert_eq!(packed.to_json()["p"], "38");
    assert_eq!(packed.to_json()["t"]["trigger"]["isMarket"], false);
}

// ── side and size from the position only ──────────────────────────────────────

#[tokio::test]
async fn side_and_size_come_from_the_fresh_position_and_the_words_say_so() {
    assert!(
        serde_json::from_value::<ProtectPositionArgs>(json!({
            "safe": "demo", "expected_safe": format!("{:#x}", Address::ZERO), "expected_chain_id": 999,
            "market": "HYPE", "stop_loss_price": "38", "size": "500"
        }))
        .is_err(),
        "a size in the request is refused at the door"
    );
    let venue = Fake::long("50", "45");
    let auth = authority(declared(None), &open_gates);
    let p = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert!(
        p.in_words.contains("your whole 50 HYPE long"),
        "{}",
        p.in_words
    );
    assert_eq!(p.orders[0].size().as_str(), "50");
}

#[tokio::test]
async fn no_open_position_means_nothing_to_protect() {
    let venue = Fake::long("2.5", "45");
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let auth = authority(declared(None), &open_gates);
    let why = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "no_position");
    assert_eq!(
        why.sentence,
        "You have no open HYPE position to protect. Nothing was placed."
    );
}

// ── HTTP 200 is not a placement ───────────────────────────────────────────────

#[tokio::test]
async fn an_ok_answer_with_nothing_resting_is_not_reported_as_placed() {
    let mut venue = Fake::long("2.5", "45");
    venue.on_submit = Box::new(|_, _| {});
    *venue.reply.lock().unwrap() = vec![Ok(ExchangeOutcome {
        status: "ok",
        reason: None,
        raw: json!({"status":"ok","response":{"type":"order","data":{"statuses":[{"error":"Reduce only order would increase position."}]}}}),
    })];
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "not_in_place");
    assert_eq!(
        out.reason.as_deref(),
        Some("Reduce only order would increase position.")
    );
    assert!(out.oids().is_empty());
    assert_eq!(
        recorded_status(out.legs[0].state),
        (
            crate::reliability::status::PRECONDITION_MISSING,
            Some("not_in_place")
        )
    );
    assert_eq!(
        recorded_status("placed").0,
        crate::reliability::status::EXECUTED
    );
}

// ── half a pair ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_half_accepted_pair_names_the_order_that_rests_and_never_says_none() {
    let mut venue = Fake::long("2.5", "45");
    venue
        .book
        .lock()
        .unwrap()
        .extend([resting_stop(7), resting_tp(8)]);
    let inner = honest();
    // The exchange keeps the stop-loss and refuses the take-profit.
    venue.on_submit = Box::new(move |body, book| {
        if body["action"]["type"] == "order" {
            let mut only_sl = body.clone();
            only_sl["action"]["orders"] = json!([body["action"]["orders"][0].clone()]);
            inner(&only_sl, book);
        } else {
            inner(body, book);
        }
    });
    *venue.reply.lock().unwrap() = vec![Ok(ExchangeOutcome {
        status: "ok",
        reason: None,
        raw: json!({"status":"ok","response":{"type":"order","data":{"statuses":[{"resting":{"oid":1003}},{"error":"Invalid TP/SL price."}]}}}),
    })];
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = confirm(&venue, &auth, &request(Some("38"), Some("52")), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "partly_placed");
    assert_eq!(out.legs[0].state, "placed");
    assert!(out.legs[0].oid.is_some());
    assert_eq!(out.legs[1].state, "not_in_place");
    assert_eq!(out.legs[1].reason.as_deref(), Some("Invalid TP/SL price."));
    let words = place_words(&out);
    assert!(
        words.contains("Your stop-loss at $38.00 is in place."),
        "{words}"
    );
    assert!(
        words.contains(
            "Your take-profit at $52.00 is NOT in place: Hyperliquid said \"Invalid TP/SL price.\""
        ),
        "{words}"
    );
    assert!(words.contains("Orbit did not try again."));
    assert!(!words.contains("nothing is in place"));
    // Only the stop-loss's predecessor is replaced; the old take-profit stays.
    assert_eq!(out.replaced, vec![7]);
    assert!(venue.book.lock().unwrap().iter().any(|r| r.oid == 8));
    assert_eq!(venue.orders_sent(), 1, "no automatic retry");
    assert_eq!(
        recorded_status(out.legs[0].state).0,
        crate::reliability::status::EXECUTED
    );
    assert_eq!(
        recorded_status(out.legs[1].state).0,
        crate::reliability::status::PRECONDITION_MISSING
    );
}

#[tokio::test]
async fn a_rejection_or_a_busy_exchange_is_named_and_nothing_old_is_cancelled() {
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    *venue.reply.lock().unwrap() = vec![Ok(crate::hl_exchange::outcome_of(429, &json!({})))];
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "busy");
    assert_eq!(
        venue.submitted().len(),
        1,
        "no cancel of the old stop after a failed placement"
    );
    assert_eq!(venue.book.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn replacing_a_stop_cancels_the_old_one_only_after_the_new_one_reads_back() {
    let venue = Fake::long("2.5", "45");
    venue
        .book
        .lock()
        .unwrap()
        .extend([resting_stop(7), resting_tp(8)]);
    let auth = authority(declared(None), &open_gates);
    let p = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert!(
        p.in_words
            .contains("This replaces your stop-loss at $35.00."),
        "{}",
        p.in_words
    );
    let (_d, nonces) = nonces();
    let out = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &p.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap();
    assert_eq!(out.state, "placed");
    assert_eq!(out.replaced, vec![7]);
    let sent = venue.submitted();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["action"]["type"], "order");
    assert_eq!(sent[1]["action"]["cancels"], json!([{"a":159,"o":7}]));
    let left: Vec<u64> = venue.book.lock().unwrap().iter().map(|r| r.oid).collect();
    assert!(left.contains(&8) && !left.contains(&7));
}

// ── gates ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_local_gates_run_at_preview_and_again_just_before_sending() {
    let venue = Fake::long("2.5", "45");
    let paused = || {
        Err(Refusal {
            state: "paused",
            sentence: "paused".into(),
            next: None,
        })
    };
    let auth = authority(declared(None), &paused);
    assert_eq!(
        preview(&venue, &auth, &request(Some("38"), None))
            .await
            .unwrap_err()
            .state,
        "paused"
    );

    // Open for both previews, closed by the time the order is signed.
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let flips = || {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
            Ok(())
        } else {
            Err(Refusal {
                state: "stopped",
                sentence: "stopped".into(),
                next: None,
            })
        }
    };
    let auth = authority(declared(None), &flips);
    let (_d, nonces) = nonces();
    let why = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap_err();
    assert_eq!(why.state, "stopped");
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn pausing_never_cancels_resting_protection() {
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    let paused = || {
        Err(Refusal {
            state: "paused",
            sentence: "paused".into(),
            next: None,
        })
    };
    let auth = authority(declared(None), &paused);
    let (_d, nonces) = nonces();
    assert!(
        confirm(&venue, &auth, &request(Some("38"), None), &nonces)
            .await
            .is_err()
    );
    assert!(
        cancel_now(&venue, &auth, Which::Both, &nonces)
            .await
            .is_err()
    );
    assert!(venue.submitted().is_empty());
    assert_eq!(venue.book.lock().unwrap().len(), 1);
}

// ── the package or nothing ────────────────────────────────────────────────────

#[tokio::test]
async fn without_the_package_field_the_answer_is_plain_words_about_0_1_6() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(Ok(None), &open_gates);
    let why = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "needs_package");
    assert_eq!(
        why.sentence,
        "Stop-loss and take-profit need Hyperliquid package 0.1.6 or later, which isn't installed for this Safe yet. Nothing was placed."
    );
    let auth = authority(Err("protective_orders_conflict"), &open_gates);
    assert_eq!(
        preview(&venue, &auth, &request(Some("38"), None))
            .await
            .unwrap_err()
            .state,
        "package_conflict"
    );
    let mut auth = authority(declared(None), &open_gates);
    auth.covered_assets = vec![0, 1];
    assert_eq!(
        preview(&venue, &auth, &request(Some("38"), None))
            .await
            .unwrap_err()
            .state,
        "market_not_covered"
    );
    let auth = authority(
        Ok(Some(ProtectiveOrders {
            kinds: vec!["tp".into()],
            reduce_only: true,
            grouping: "na".into(),
            market_slippage_bps: None,
            unlisted_market_slippage_bps: None,
        })),
        &open_gates,
    );
    assert_eq!(
        preview(&venue, &auth, &request(Some("38"), None))
            .await
            .unwrap_err()
            .state,
        "kind_not_allowed"
    );
    assert!(
        preview(&venue, &auth, &request(None, Some("52")))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn an_unreadable_package_list_refuses_in_its_own_words() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(Err("packages_unreadable"), &open_gates);
    let why = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "packages_unreadable");
    assert_eq!(
        why.sentence,
        "Orbit couldn't read which packages are installed for this Safe, so it placed nothing."
    );
}

// ── only a pinned curator's package inside the owner-signed root ──────────────

fn perp_template_with_field(curator_id: &str, pubkey: Address) -> crate::packages::PackageManifest {
    let mut m: crate::packages::PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    m.metadata.permission_template = Some(crate::packages::PermissionTemplate {
        kind: crate::packages::PermissionTemplateKind::HyperliquidNativePerpsV1,
    });
    m.curator.id = curator_id.into();
    m.curator.pubkey = pubkey;
    m.chains.get_mut("999").unwrap().protective_orders = Some(ProtectiveOrders {
        kinds: vec!["tp".into(), "sl".into()],
        reduce_only: true,
        grouping: "positionTpsl".into(),
        market_slippage_bps: Some(9999),
        unlisted_market_slippage_bps: None,
    });
    m
}

#[test]
fn an_unpinned_curators_declaration_is_never_used() {
    let curator_key = Address::repeat_byte(0x77);
    let root: Vec<String> = vec!["1101".into(), "1102".into(), "1103".into()];
    let pins = std::collections::BTreeMap::from([("orbit-test".to_owned(), curator_key)]);
    // Pinned and in the root: used.
    let good = perp_template_with_field("orbit-test", curator_key);
    let (d, covered) = trusted_declaration([&good], &pins, &root, &[]);
    assert!(d.unwrap().is_some());
    assert_eq!(covered.assets, vec![0, 1, 159]);
    // A curator nobody pinned: treated as absent.
    let stranger = perp_template_with_field("x", Address::repeat_byte(0x99));
    let (d, covered) = trusted_declaration([&stranger], &pins, &root, &[]);
    assert_eq!(d, Ok(None));
    assert!(covered.assets.is_empty());
    // A pinned curator id with a different key: absent too.
    let impostor = perp_template_with_field("orbit-test", Address::repeat_byte(0x99));
    assert_eq!(
        trusted_declaration([&impostor], &pins, &root, &[]).0,
        Ok(None)
    );
    // The shipped pin counts, but only with the shipped key.
    let shipped = perp_template_with_field("dialectic", Address::repeat_byte(0x99));
    assert_eq!(
        trusted_declaration([&shipped], &Default::default(), &root, &[]).0,
        Ok(None)
    );
    // An untrusted copy beside a trusted one cannot change the answer.
    let (d, _) = trusted_declaration([&good, &stranger], &pins, &root, &[]);
    assert_eq!(d.unwrap().unwrap().market_slippage_bps, Some(9999));
}

#[test]
fn a_declaration_from_a_package_outside_the_owner_signed_root_is_never_used() {
    let curator_key = Address::repeat_byte(0x77);
    let pins = std::collections::BTreeMap::from([("orbit-test".to_owned(), curator_key)]);
    let m = perp_template_with_field("orbit-test", curator_key);
    // No composed root at all.
    assert_eq!(trusted_declaration([&m], &pins, &[], &[]).0, Ok(None));
    // A root that composes only other positions.
    assert_eq!(
        trusted_declaration([&m], &pins, &["9999".into()], &[]).0,
        Ok(None)
    );
    // Only HYPE's prototype in the root: only HYPE is covered.
    let (d, covered) = trusted_declaration([&m], &pins, &["1103".into()], &[]);
    assert!(d.unwrap().is_some());
    assert_eq!(covered.assets, vec![159]);
    assert_eq!(
        covered.listed,
        vec![0, 1, 159],
        "the package lists all three"
    );
}

// ── a perps root holds harvest instructions only ──────────────────────────────

/// The real Hyperliquid perps root: every instruction is a harvest one, so
/// the module values none of its positions, yet it governs all of them.
async fn harvest_only_perps_root() -> crate::instructions::InstructionLibrary {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let lib = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(fixture),
    )
    .await
    .expect("the perps root fixture loads");
    assert!(
        lib.iter()
            .all(|a| a.kind == crate::instructions::ActionKind::Harvest),
        "the fixture must hold harvest instructions only"
    );
    assert!(
        lib.position_ids().is_empty(),
        "no accounting instruction, so no valued position"
    );
    lib
}

/// The pinned perps package, with its declared stop-loss and take-profit, and the authority
/// Orbit derives from it and the Safe's root.
fn derived_authority<'a>(
    root: &[String],
    gates: &'a (dyn Fn() -> Result<(), Refusal> + Send + Sync),
) -> Authority<'a> {
    let curator_key = Address::repeat_byte(0x77);
    let pins = std::collections::BTreeMap::from([("orbit-test".to_owned(), curator_key)]);
    let mut package = perp_template_with_field("orbit-test", curator_key);
    package.version = "0.1.6".into();
    let (declared, covered) = trusted_declaration([&package], &pins, root, &[]);
    let mut auth = authority(declared, gates);
    auth.covered_assets = covered.assets;
    auth.listed_assets = covered.listed;
    auth
}

#[tokio::test]
async fn a_harvest_only_perps_root_with_the_0_1_6_package_previews_and_places() {
    let lib = harvest_only_perps_root().await;
    let root = lib.rooted_position_ids();
    assert_eq!(root, vec!["1100", "1101", "1102", "1103"]);
    let auth = derived_authority(&root, &open_gates);
    assert!(
        matches!(&auth.declared, Ok(Some(_))),
        "the package is found: {:?}",
        auth.declared
    );
    assert_eq!(auth.covered_assets, vec![0, 1, 159]);

    let venue = Fake::long("2.5", "45");
    let req = request(Some("38"), Some("52"));
    let p = preview(&venue, &auth, &req).await.unwrap();
    assert!(venue.submitted().is_empty(), "a preview sends nothing");

    // The binding preview id still holds: a wrong one places nothing.
    let (_d, nonces) = nonces();
    let wrong = place(
        &venue,
        &auth,
        &req,
        "not-the-preview",
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_ne!(wrong.state, "placed");
    assert!(venue.submitted().is_empty(), "{wrong:?}");

    let out = place(&venue, &auth, &req, &p.id, &spent(), &key(), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "placed", "{:?}", out.legs);
    let sent = venue.submitted();
    assert_eq!(sent.len(), 1);
    for o in sent[0]["action"]["orders"].as_array().unwrap() {
        assert_eq!(o["r"], true, "reduce-only");
    }
}

#[tokio::test]
async fn on_a_harvest_only_perps_root_a_market_outside_the_package_is_still_refused() {
    let lib = harvest_only_perps_root().await;
    let auth = derived_authority(&lib.rooted_position_ids(), &open_gates);
    // SOL is a real Hyperliquid market the package does not declare.
    let venue = Fake::long("2.5", "45");
    *venue.market.lock().unwrap() = vec![Ok(Some(MarketFacts {
        coin: "SOL".into(),
        asset: 5,
        sz_decimals: 2,
        mark: WireDecimal::parse("45").unwrap(),
    }))];
    let mut req = request(Some("38"), None);
    req.market = "SOL".into();
    let why = preview(&venue, &auth, &req).await.unwrap_err();
    assert_eq!(why.state, "market_not_covered");
    assert!(venue.submitted().is_empty());

    // A root without HYPE's position leaves HYPE uncovered, even with the
    // package installed.
    let without_hype: Vec<String> = lib
        .rooted_position_ids()
        .into_iter()
        .filter(|p| p != "1103")
        .collect();
    let auth = derived_authority(&without_hype, &open_gates);
    let venue = Fake::long("2.5", "45");
    let why = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "market_not_covered");
}

/// The Service path: a HyperEVM Safe whose root is the harvest-only perps root, with the pinned
/// package installed. `protective_declared` must find the package and its markets.
#[tokio::test]
async fn the_service_finds_the_0_1_6_package_over_a_harvest_only_perps_root() {
    let dir = tempfile::tempdir().unwrap();
    let curator_key = Address::repeat_byte(0x77);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        let m = s.machines.get_mut("demo").unwrap();
        m.chain = "hyperevm".into();
        m.rootfile = Some(crate::settings::RootfileSource::Local(fixture));
        s.packages
            .trusted_curators
            .insert("orbit-test".into(), curator_key);
    })
    .await;
    // No package yet: plainly absent.
    assert_eq!(svc.protective_declared("demo").0, Ok(None));

    let mut manifest = perp_template_with_field("orbit-test", curator_key);
    manifest.version = "0.1.6".into();
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    let (declared, covered) = svc.protective_declared("demo");
    assert!(matches!(declared, Ok(Some(_))), "{declared:?}");
    assert_eq!(covered.assets, vec![0, 1, 159]);
}

// ── the signer registration ───────────────────────────────────────────────────

#[tokio::test]
async fn an_expired_registration_is_not_ready_and_names_the_renewal() {
    let mut venue = Fake::long("2.5", "45");
    venue.agents = Ok(vec![ExtraAgent {
        address: operator(),
        name: "orbit".into(),
        valid_until_ms: Some(NOW - 1),
        expiry_unreadable: false,
    }]);
    let auth = authority(declared(None), &open_gates);
    let why = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "signer_not_registered");
    assert!(why.sentence.contains("expired"), "{}", why.sentence);
    assert!(
        why.next
            .as_deref()
            .unwrap_or("")
            .contains("prepare_hyperliquid_signer")
    );
    venue.agents = Err("busy");
    assert_eq!(
        preview(&venue, &auth, &request(Some("38"), None))
            .await
            .unwrap_err()
            .state,
        "busy"
    );
}

#[tokio::test]
async fn neither_price_or_a_garbled_price_is_refused_plainly() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(None), &open_gates);
    assert_eq!(
        preview(&venue, &auth, &request(None, None))
            .await
            .unwrap_err()
            .state,
        "nothing_asked"
    );
    assert_eq!(
        preview(&venue, &auth, &request(Some("-38"), None))
            .await
            .unwrap_err()
            .state,
        "bad_price"
    );
    assert_eq!(
        preview(&venue, &auth, &request(Some("38.12345"), None))
            .await
            .unwrap_err()
            .state,
        "bad_price"
    );
}

// ── cancel ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn cancel_names_only_this_markets_reduce_only_triggers_of_the_asked_kind() {
    let venue = Fake::long("2.5", "45");
    {
        let mut book = venue.book.lock().unwrap();
        book.extend([resting_stop(7), resting_tp(8)]);
        let mut limit = row(9, None, "35");
        limit.is_trigger = false;
        limit.reduce_only = false;
        let mut opening_stop = resting_stop(10);
        opening_stop.reduce_only = false;
        let mut other_market = resting_stop(11);
        other_market.coin = "BTC".into();
        book.extend([limit, opening_stop, other_market]);
    }
    let auth = authority(Ok(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = cancel_now(&venue, &auth, Which::StopLoss, &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "cancelled");
    assert_eq!(out.oids, vec![7]);
    assert_eq!(
        venue.submitted()[0]["action"]["cancels"],
        json!([{"a":159,"o":7}])
    );
    let out = cancel_now(&venue, &auth, Which::Both, &nonces)
        .await
        .unwrap();
    assert_eq!(out.oids, vec![8]);
    let out = cancel_now(&venue, &auth, Which::Both, &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "nothing_to_cancel");
    assert_eq!(venue.submitted().len(), 2);
}

/// The scope's "just read" set comes from a fresh book read, so a caller naming the wrong oid
/// is refused by layer 2 before anything is sent.
#[tokio::test]
async fn cancel_rows_refuses_an_oid_that_is_not_a_resting_reduce_only_trigger() {
    let venue = Fake::long("2.5", "45");
    let mut limit = row(9, None, "35");
    limit.is_trigger = false;
    limit.reduce_only = false;
    venue.book.lock().unwrap().extend([limit, resting_stop(7)]);
    let auth = authority(Ok(None), &open_gates);
    let (_d, nonces) = nonces();
    for wrong in [vec![9], vec![7, 9], vec![404]] {
        let why = cancel_rows(&venue, &auth, "HYPE", 159, &wrong, &key(), &nonces)
            .await
            .unwrap_err();
        assert_eq!(why, "not_signed", "{wrong:?}");
    }
    // Another market's name for the same oid: not a resting trigger THERE.
    assert_eq!(
        cancel_rows(&venue, &auth, "BTC", 0, &[7], &key(), &nonces).await,
        Err("not_signed")
    );
    assert!(venue.submitted().is_empty());
    assert_eq!(
        cancel_rows(&venue, &auth, "HYPE", 159, &[7], &key(), &nonces).await,
        Ok(vec![7])
    );
}

// ── cleanup after a close ─────────────────────────────────────────────────────

/// Orbit's placement record: oid → when Orbit placed it.
fn ours(entries: &[(u64, u64)]) -> Placed {
    entries.iter().copied().collect()
}

async fn cleanup(
    venue: &Fake,
    ours: &Placed,
    gates: &(dyn Fn() -> Result<(), Refusal> + Send + Sync),
) -> CancelOutcome {
    let (_d, nonces) = nonces();
    cancel_after_close(
        venue,
        safe(),
        "HYPE",
        operator(),
        NOW,
        ours,
        &key(),
        &nonces,
        3,
        gates,
        &clock,
    )
    .await
}

#[tokio::test]
async fn after_a_close_leftover_protection_is_cancelled_and_reads_back_gone() {
    let venue = Fake::long("2.5", "45");
    venue
        .book
        .lock()
        .unwrap()
        .extend([resting_stop(7), resting_tp(8)]);
    // First read still open (the close lands a moment later), then flat.
    *venue.positions.lock().unwrap() = vec![Ok(Some("2.5".into())), Ok(None)];
    let out = cleanup(
        &venue,
        &ours(&[(7, NOW - 60_000), (8, NOW - 60_000)]),
        &open_gates,
    )
    .await;
    assert_eq!(out.state, "cancelled", "{out:?}");
    assert_eq!(out.oids, vec![7, 8]);
    assert!(venue.book.lock().unwrap().is_empty());

    // Still open after every read (a partial close): nothing is cancelled.
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    let out = cleanup(&venue, &ours(&[(7, NOW - 60_000)]), &open_gates).await;
    assert_eq!(out.state, "position_still_open");
    assert!(venue.submitted().is_empty());

    // The exchange already removed them (positionTpsl): nothing to do.
    let venue = Fake::long("2.5", "45");
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let out = cleanup(&venue, &ours(&[(7, NOW - 60_000)]), &open_gates).await;
    assert_eq!(out.state, "nothing_to_cancel");
    assert!(venue.submitted().is_empty());
}

/// Never protection placed after the close, never an order Orbit did not place.
#[tokio::test]
async fn close_cleanup_never_cancels_protection_placed_after_the_close() {
    let venue = Fake::long("2.5", "45");
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let mut after = resting_stop(8);
    after.placed_ms = Some(NOW + 5_000); // a new position's stop, placed after the close
    let mut no_time = resting_tp(10);
    no_time.placed_ms = None; // the exchange did not say when
    venue.book.lock().unwrap().extend([
        resting_stop(7), // Orbit's, before the close
        after,           // Orbit's, after the close
        resting_tp(9),   // placed elsewhere (not in Orbit's record)
        no_time,         // Orbit's, but not provably before the close
    ]);
    let record = ours(&[(7, NOW - 60_000), (8, NOW + 4_000), (10, NOW - 60_000)]);
    let out = cleanup(&venue, &record, &open_gates).await;
    assert_eq!(out.state, "cancelled");
    assert_eq!(out.oids, vec![7]);
    let left: Vec<u64> = venue.book.lock().unwrap().iter().map(|r| r.oid).collect();
    assert_eq!(left, vec![8, 9, 10]);

    // A position re-opened before the send: nothing is cancelled.
    let venue = Fake::long("2.5", "45");
    *venue.positions.lock().unwrap() = vec![Ok(None), Ok(Some("1".into()))];
    venue.book.lock().unwrap().push(resting_stop(7));
    let out = cleanup(&venue, &ours(&[(7, NOW - 60_000)]), &open_gates).await;
    assert_eq!(out.state, "position_still_open");
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn close_cleanup_names_unknown_states_and_never_claims_an_unconfirmed_cancel() {
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    *venue.positions.lock().unwrap() = vec![Err("busy")];
    let out = cleanup(&venue, &ours(&[(7, NOW - 60_000)]), &open_gates).await;
    assert_eq!(out.state, "position_unreadable");
    assert!(venue.submitted().is_empty());
    assert!(close_cleanup_is_recorded(out.state));
    assert!(!close_cleanup_is_recorded("nothing_to_cancel"));

    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    venue
        .book_unreadable_after_submit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let out = cleanup(&venue, &ours(&[(7, NOW - 60_000)]), &open_gates).await;
    assert_eq!(out.state, "unconfirmed");
    assert!(out.oids.is_empty());
}

#[tokio::test]
async fn close_cleanup_rechecks_the_stop_switch_before_sending() {
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    *venue.positions.lock().unwrap() = vec![Ok(None)];
    let calls = std::sync::atomic::AtomicUsize::new(0);
    // Open while reading, engaged by the time of the send.
    let stops = || {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            Ok(())
        } else {
            Err(Refusal {
                state: "stopped",
                sentence: "stopped".into(),
                next: None,
            })
        }
    };
    let out = cleanup(&venue, &ours(&[(7, NOW - 60_000)]), &stops).await;
    assert_eq!(out.state, "stopped");
    assert!(venue.submitted().is_empty());
}

/// The placement record. A missing record is empty; an unreadable one is an error (the cleanup
/// then cancels nothing); writes keep earlier entries.
#[test]
fn the_placement_record_is_exact_and_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hyperliquid").join("protective-x.json");
    assert_eq!(registry_read(&path).unwrap(), Default::default());
    registry_add(&path, 159, &[7, 8], NOW).unwrap();
    registry_add(&path, 0, &[9], NOW + 1).unwrap();
    let all = registry_read(&path).unwrap();
    assert_eq!(all[&159], ours(&[(7, NOW), (8, NOW)]));
    assert_eq!(all[&0], ours(&[(9, NOW + 1)]));
    std::fs::write(&path, b"{not json").unwrap();
    assert_eq!(registry_read(&path), Err("registry_unreadable"));
    assert!(
        registry_add(&path, 159, &[1], NOW).is_err(),
        "never overwrite what can't be read"
    );
}

// ── fail-open state ───────────────────────────────────────────────────────────

#[tokio::test]
async fn an_unreadable_position_refuses_in_plain_words() {
    let venue = Fake::long("2.5", "45");
    *venue.positions.lock().unwrap() = vec![Err("position_unreadable")];
    let auth = authority(declared(None), &open_gates);
    let why = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap_err();
    assert_eq!(why.state, "position_unreadable");
    assert_eq!(
        why.sentence,
        "Hyperliquid's answer about your HYPE position couldn't be read, so Orbit placed nothing. Try again in a minute."
    );
}

#[tokio::test]
async fn a_placement_that_cannot_be_read_back_is_unconfirmed_and_sent_once() {
    let venue = Fake::long("2.5", "45");
    venue
        .book_unreadable_after_submit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "unconfirmed");
    assert!(out.oids().is_empty());
    assert_eq!(venue.submitted().len(), 1, "never re-sent");
    assert_eq!(
        recorded_status(out.legs[0].state),
        (
            crate::reliability::status::PENDING,
            Some("protective_order_not_read_back")
        )
    );
    let venue = Fake::long("2.5", "45");
    *venue.reply.lock().unwrap() = vec![Err("timed out".into())];
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "unconfirmed");
    assert_eq!(venue.submitted().len(), 1);
    let venue = Fake::long("2.5", "45");
    *venue.reply.lock().unwrap() = vec![Ok(crate::hl_exchange::outcome_of(
        502,
        &json!({"response": ""}),
    ))];
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "unconfirmed");
}

#[tokio::test]
async fn a_cancel_that_cannot_be_read_back_is_never_reported_as_cancelled() {
    let venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    venue
        .book_unreadable_after_submit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let auth = authority(Ok(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = cancel_now(&venue, &auth, Which::StopLoss, &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "unconfirmed");
    assert!(out.oids.is_empty());
    assert_eq!(
        recorded_status(out.state).0,
        crate::reliability::status::PENDING
    );

    let mut venue = Fake::long("2.5", "45");
    venue.on_submit = Box::new(|_, _| {});
    venue.book.lock().unwrap().push(resting_stop(7));
    let out = cancel_now(&venue, &auth, Which::StopLoss, &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "still_resting");
    assert_eq!(
        recorded_status(out.state).0,
        crate::reliability::status::PRECONDITION_MISSING
    );
}

#[tokio::test]
async fn a_replacement_whose_old_order_was_not_cancelled_says_so() {
    let mut venue = Fake::long("2.5", "45");
    venue.book.lock().unwrap().push(resting_stop(7));
    let inner = honest();
    venue.on_submit = Box::new(move |body, book| {
        if body["action"]["type"] == "order" {
            inner(body, book);
        }
    });
    *venue.reply.lock().unwrap() = vec![
        ok(),
        Ok(crate::hl_exchange::outcome_of(
            200,
            &json!({"status":"err","response":"Order was never placed, already canceled, or filled."}),
        )),
    ];
    let auth = authority(declared(None), &open_gates);
    let (_d, nonces) = nonces();
    let out = confirm(&venue, &auth, &request(Some("38"), None), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "placed");
    assert!(out.replaced.is_empty());
    assert_eq!(out.replace_left, vec![7]);
    assert!(place_words(&out).contains("may still be there too"));
}

// ── the position read itself fails closed ─────────────────────────────────────

fn chs(rows: Value) -> Value {
    json!({"assetPositions": rows, "marginSummary": {}})
}
fn pos(coin: &str, szi: &str) -> Value {
    json!({"type": "oneWay", "position": {"coin": coin, "szi": szi}})
}

#[test]
fn the_position_parser_is_exact_and_never_reads_unknown_as_flat() {
    assert_eq!(
        parse_position(&chs(json!([pos("HYPE", "-2.5")])), "HYPE"),
        Ok(Some("-2.5".into()))
    );
    assert_eq!(
        parse_position(&chs(json!([pos("HYPE", "0.0")])), "HYPE"),
        Ok(None)
    );
    assert_eq!(
        parse_position(&chs(json!([pos("BTC", "1")])), "HYPE"),
        Ok(None)
    );
    assert_eq!(parse_position(&chs(json!([])), "HYPE"), Ok(None));
    for (name, body) in [
        ("garbled size", chs(json!([pos("HYPE", "abc")]))),
        ("empty size", chs(json!([pos("HYPE", "")]))),
        ("exponent", chs(json!([pos("HYPE", "1e3")]))),
        (
            "garbled size on ANOTHER coin",
            chs(json!([pos("BTC", "x"), pos("HYPE", "1")])),
        ),
        (
            "duplicate coin",
            chs(json!([pos("HYPE", "1"), pos("HYPE", "2")])),
        ),
        (
            "not oneWay",
            chs(json!([{"type": "hedged", "position": {"coin": "HYPE", "szi": "1"}}])),
        ),
        (
            "no type",
            chs(json!([{"position": {"coin": "HYPE", "szi": "1"}}])),
        ),
        (
            "numeric szi",
            chs(json!([{"type": "oneWay", "position": {"coin": "HYPE", "szi": 1}}])),
        ),
        ("missing assetPositions", json!({"marginSummary": {}})),
        ("assetPositions not a list", json!({"assetPositions": {}})),
    ] {
        assert_eq!(
            parse_position(&body, "HYPE"),
            Err("position_unreadable"),
            "{name}"
        );
    }
}

/// End to end: the production transport over a loopback Info endpoint.
#[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
#[tokio::test]
async fn an_unreadable_position_from_the_exchange_is_never_flat_end_to_end() {
    let served = std::sync::Arc::new(Mutex::new(Value::Null));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let body = served.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let body = body.clone();
            async move {
                assert_eq!(req["type"], "clearinghouseState");
                axum::Json(body.lock().unwrap().clone())
            }
        }),
    );
    let _server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _env = crate::reads::hypercore::INFO_URL_ENV
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &endpoint) };
    let venue = HttpVenue { safe: safe() };
    let cases = [
        (chs(json!([pos("HYPE", "abc")])), Err("position_unreadable")),
        (
            chs(json!([pos("HYPE", "1"), pos("HYPE", "1")])),
            Err("position_unreadable"),
        ),
        (
            chs(json!([{"type": "hedged", "position": {"coin": "HYPE", "szi": "1"}}])),
            Err("position_unreadable"),
        ),
        (json!({"marginSummary": {}}), Err("position_unreadable")),
        (chs(json!([pos("HYPE", "2.5")])), Ok(Some("2.5".to_owned()))),
        (chs(json!([pos("HYPE", "0.0")])), Ok(None)),
    ];
    let mut results = vec![];
    for (body, _) in &cases {
        *served.lock().unwrap() = body.clone();
        results.push(venue.position("HYPE").await);
    }
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    for ((body, expected), got) in cases.iter().zip(results) {
        assert_eq!(&got, expected, "{body}");
    }
}

// ── wire parsing ────────────────────────────────────────────────────────────

#[test]
fn frontend_open_orders_parse_exactly_and_refuse_hostile_rows() {
    let body = json!([
        {"coin":"HYPE","side":"A","limitPx":"36.1","sz":"2.5","oid":91,"timestamp":1,"triggerCondition":"Price below 38","isTrigger":true,"triggerPx":"38.0","children":[],"isPositionTpsl":true,"reduceOnly":true,"orderType":"Stop Market","origSz":"2.5","tif":null,"cloid":null},
        {"coin":"HYPE","side":"A","limitPx":"52.0","sz":"2.5","oid":92,"timestamp":2,"triggerCondition":"Price above 52","isTrigger":true,"triggerPx":"52.0","children":[],"isPositionTpsl":true,"reduceOnly":true,"orderType":"Take Profit Limit","origSz":"2.5","tif":null,"cloid":null},
        {"coin":"BTC","side":"B","limitPx":"90000.0","sz":"0.01","oid":93,"isTrigger":false,"triggerPx":"0.0","children":[],"isPositionTpsl":false,"reduceOnly":false,"orderType":"Limit","origSz":"0.01","tif":"Gtc","cloid":null}
    ]);
    let rows = parse_open_orders(&body).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].kind, Some(ProtectiveKind::StopLoss));
    assert_eq!(rows[0].trigger_px.as_ref().unwrap().as_str(), "38");
    assert_eq!(rows[0].placed_ms, Some(1));
    assert!(!rows[0].is_buy && rows[0].reduce_only && rows[0].is_trigger);
    assert_eq!(rows[1].kind, Some(ProtectiveKind::TakeProfit));
    assert_eq!(rows[2].kind, None);
    assert_eq!(rows[2].placed_ms, None);
    assert!(rows[2].trigger_px.is_none(), "a zero trigger is no trigger");
    let odd = json!([{"coin":"HYPE","side":"A","sz":"1","oid":1,"isTrigger":true,"triggerPx":"38","reduceOnly":"true","orderType":"Stop Market"}]);
    assert!(!parse_open_orders(&odd).unwrap()[0].reduce_only);
    for hostile in [
        json!({"not":"a list"}),
        json!([{"coin":"HYPE","side":"A","oid":"91"}]),
        json!([{"coin":"x".repeat(300),"side":"A","oid":1}]),
    ] {
        assert!(parse_open_orders(&hostile).is_err(), "{hostile}");
    }
}

/// A book larger than Orbit reads is unreadable, not truncated.
#[test]
fn an_oversized_book_is_unreadable_not_truncated() {
    let one = |oid: u64| json!({"coin":"HYPE","side":"A","oid":oid,"isTrigger":false,"reduceOnly":false,"orderType":"Limit"});
    let full: Vec<Value> = (0..512).map(one).collect();
    assert_eq!(
        parse_open_orders(&Value::Array(full.clone()))
            .unwrap()
            .len(),
        512
    );
    let mut over = full;
    over.push(one(9999));
    assert_eq!(
        parse_open_orders(&Value::Array(over)),
        Err("open_orders_too_many")
    );
}

#[test]
fn market_names_are_read_the_way_people_write_them() {
    assert_eq!(coin_of("HYPE"), Some("HYPE".into()));
    assert_eq!(coin_of(" hype-perp "), Some("HYPE".into()));
    assert_eq!(coin_of("BTC-PERP"), Some("BTC".into()));
    assert_eq!(coin_of(""), None);
    // HIP-3 (0.1.15): a dex market is named as Hyperliquid lists it. Whether it may be protected
    // is the permissions' to say (`covered_assets`), and only declared dexes' markets are there.
    assert_eq!(coin_of("xyz:SOL"), Some("xyz:SOL".into()));
}

#[test]
fn the_market_read_takes_index_decimals_and_mark_and_never_guesses() {
    let body = json!([
        {"universe": [{"name":"BTC","szDecimals":5},{"name":"ETH","szDecimals":4},{"name":"HYPE","szDecimals":2}]},
        [{"markPx":"90000.0"},{"markPx":"3000.5"},{"markPx":"45.123"}]
    ]);
    assert_eq!(
        parse_market(&body, "HYPE").unwrap(),
        Some(MarketFacts {
            asset: 2,
            ..hype("45.123")
        }),
        "the index is the universe position"
    );
    assert_eq!(parse_market(&body, "SOL").unwrap(), None);
    let dup = json!([{"universe": [{"name":"HYPE","szDecimals":2},{"name":"HYPE","szDecimals":2}]}, [{"markPx":"1"},{"markPx":"2"}]]);
    assert!(parse_market(&dup, "HYPE").is_err());
    let no_mark = json!([{"universe": [{"name":"HYPE","szDecimals":2}]}, [{"markPx":null}]]);
    assert!(parse_market(&no_mark, "HYPE").is_err());
}

// ── which executions count as a close ─────────────────────────────────────────

/// The package's real close: a harvest call named by its label, not a manage call ending in a
/// position id.
fn real_close_call() -> crate::writes::build::CallSpec {
    serde_json::from_value(json!({
        "kind": "harvest",
        "action": "hyperliquid.close_position.BTC perpetual (USDC margin)",
        "params": {"is_buy": false, "limit_px": "50000000000", "sz": "100", "slot": "0"}
    }))
    .unwrap()
}

fn executed(status: &str, duplicate: bool) -> crate::pipeline::ExecOutcome {
    crate::pipeline::ExecOutcome::Executed(
        serde_json::from_value(json!({
            "idempotency_key": "rc2-close-1", "duplicate": duplicate, "status": status,
            "tx_hash": null, "gas_used": null, "block": null, "decoded_events": []
        }))
        .unwrap(),
    )
}

#[test]
fn any_action_that_executed_now_triggers_the_sweep_whatever_its_shape() {
    // The real close is a harvest call, and that is the shape the product
    // produces; the trigger does not look at the call at all.
    assert!(matches!(
        real_close_call(),
        crate::writes::build::CallSpec::Harvest { .. }
    ));
    assert!(executed_now(&executed("success", false)));
    assert!(!executed_now(&executed("success", true)), "a replay");
    assert!(!executed_now(&executed("reverted", false)));
    assert!(!executed_now(&executed("pending", false)));
}

// ── the sweep after an executed action ────────────────────────────────────────

fn btc(mark: &str) -> MarketFacts {
    MarketFacts {
        coin: "BTC".into(),
        asset: 0,
        sz_decimals: 5,
        mark: WireDecimal::parse(mark).unwrap(),
    }
}

fn btc_row(oid: u64, kind: Option<ProtectiveKind>, trigger: &str) -> OpenRow {
    let mut r = row(oid, kind, trigger);
    r.coin = "BTC".into();
    r.size = "0.001".into();
    r
}

/// The book after protect_position on BTC: Orbit's stop-loss and take-profit (in its record),
/// plus a trigger and a limit Orbit did not place.
fn btc_after_protect(position: Vec<Result<Option<String>, &'static str>>) -> Fake {
    let venue = Fake::long("0.001", "80000");
    *venue.positions.lock().unwrap() = position;
    *venue.market.lock().unwrap() = vec![Ok(Some(btc("80000")))];
    venue.book.lock().unwrap().extend([
        btc_row(7, Some(ProtectiveKind::StopLoss), "70000"),
        btc_row(8, Some(ProtectiveKind::TakeProfit), "95000"),
        btc_row(9, Some(ProtectiveKind::StopLoss), "60000"), // another app's
        btc_row(10, None, "75000"),                          // a plain limit
    ]);
    venue
}

fn btc_record() -> std::collections::BTreeMap<u32, Placed> {
    std::collections::BTreeMap::from([(0, ours(&[(7, NOW - 60_000), (8, NOW - 60_000)]))])
}

async fn sweep(
    venue: &Fake,
    placed: &std::collections::BTreeMap<u32, Placed>,
) -> Result<Vec<SweepRow>, &'static str> {
    let (_d, nonces) = nonces();
    sweep_protection(
        venue,
        safe(),
        operator(),
        NOW,
        placed,
        &key(),
        &nonces,
        3,
        &open_gates,
        &clock,
    )
    .await
}

fn left(venue: &Fake) -> Vec<u64> {
    venue.book.lock().unwrap().iter().map(|r| r.oid).collect()
}

#[tokio::test]
async fn the_real_harvest_close_cancels_both_leftovers_and_nothing_else() {
    assert!(executed_now(&executed("success", false)));
    // The close lands on Core a moment after the transaction: open, then flat.
    let venue = btc_after_protect(vec![Ok(Some("0.001".into())), Ok(None)]);
    let rows = sweep(&venue, &btc_record()).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].coin, "BTC");
    assert_eq!(rows[0].outcome.state, "cancelled", "{rows:?}");
    assert_eq!(rows[0].outcome.oids, vec![7, 8]);
    assert_eq!(
        rows[0].outcome.in_words,
        "Your BTC position is closed, so Orbit cancelled your stop-loss at $70,000.00 and your take-profit at $95,000.00 on BTC."
    );
    // Orders Orbit did not place are untouched.
    assert_eq!(left(&venue), vec![9, 10]);
    let sent = venue.submitted();
    assert_eq!(sent.len(), 1, "one cancel");
    assert_eq!(sent[0]["action"]["type"], "cancel");
    let cancelled: Vec<u64> = sent[0]["action"]["cancels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["o"].as_u64().unwrap())
        .collect();
    assert_eq!(cancelled, vec![7, 8]);
}

#[tokio::test]
async fn a_partial_reduce_cancels_nothing() {
    let venue = btc_after_protect(vec![Ok(Some("0.0005".into()))]);
    let rows = sweep(&venue, &btc_record()).await.unwrap();
    assert_eq!(rows[0].outcome.state, "position_still_open");
    assert!(venue.submitted().is_empty());
    assert_eq!(left(&venue), vec![7, 8, 9, 10]);
}

/// An order that turns a long into a short, or back, never leaves the position flat. The orders
/// for the old side go; the user's own and the ones for the new side stay.
#[tokio::test]
async fn a_position_that_turned_round_loses_only_its_old_sides_orders() {
    let both_sides = |positions| {
        let venue = btc_after_protect(positions);
        let mut short_stop = btc_row(11, Some(ProtectiveKind::StopLoss), "99000");
        short_stop.is_buy = true;
        venue.book.lock().unwrap().push(short_stop);
        venue
    };
    let mut record = btc_record();
    record.get_mut(&0).unwrap().insert(11, NOW - 60_000);

    // The fill lands a moment later: still long at first, then short.
    let venue = both_sides(vec![Ok(Some("0.001".into())), Ok(Some("-0.001".into()))]);
    let rows = sweep(&venue, &record).await.unwrap();
    assert_eq!(rows[0].outcome.state, "cancelled", "{rows:?}");
    assert_eq!(rows[0].outcome.oids, vec![7, 8]);
    assert_eq!(
        rows[0].outcome.in_words,
        "Your BTC position is now short, so Orbit cancelled your stop-loss at $70,000.00 and your take-profit at $95,000.00 from the earlier long."
    );
    assert_eq!(left(&venue), vec![9, 10, 11]);
    assert_eq!(venue.submitted().len(), 1, "one cancel");

    // From short to long: only the short's stop goes.
    let venue = both_sides(vec![Ok(Some("0.001".into()))]);
    let rows = sweep(&venue, &record).await.unwrap();
    assert_eq!(rows[0].outcome.oids, vec![11]);
    assert_eq!(left(&venue), vec![7, 8, 9, 10]);

    // It turned back before the send: nothing is cancelled.
    let venue = btc_after_protect(vec![Ok(Some("-0.001".into())), Ok(Some("0.001".into()))]);
    let rows = sweep(&venue, &btc_record()).await.unwrap();
    assert_eq!(rows[0].outcome.state, "position_still_open");
    assert!(venue.submitted().is_empty());
}

/// A cancel that fails after a turn is recorded, and the words say the old stop is still there.
#[tokio::test]
async fn an_old_sides_stop_that_could_not_be_cancelled_is_said() {
    let answer = |status: &'static str| {
        let mut out = ok().unwrap();
        out.status = status;
        Ok(out)
    };
    for (reply, state, said) in [
        (answer("rejected"), "rejected", "are still there"),
        (
            Err("timed out".to_owned()),
            "unconfirmed",
            "may still be there",
        ),
    ] {
        let venue = btc_after_protect(vec![Ok(Some("-0.001".into()))]);
        *venue.reply.lock().unwrap() = vec![reply];
        let rows = sweep(&venue, &btc_record()).await.unwrap();
        let out = &rows[0].outcome;
        assert_eq!(out.state, state);
        assert!(close_cleanup_is_recorded(out.state));
        let words = out.reason.as_deref().unwrap();
        assert!(words.contains(said), "{words}");
        assert!(words.contains("your stop-loss at $70,000.00"), "{words}");
        assert_eq!(left(&venue), vec![7, 8, 9, 10]);
    }
}

#[tokio::test]
async fn a_failed_read_back_cancels_nothing_and_is_said() {
    // The position can't be read: unknown, never flat.
    let venue = btc_after_protect(vec![Err("busy")]);
    let rows = sweep(&venue, &btc_record()).await.unwrap();
    assert_eq!(rows[0].outcome.state, "position_unreadable");
    assert!(close_cleanup_is_recorded(rows[0].outcome.state));
    assert!(venue.submitted().is_empty());
    assert_eq!(left(&venue), vec![7, 8, 9, 10]);

    // The open orders can't be read: nothing is looked at or cancelled.
    let venue = btc_after_protect(vec![Ok(None)]);
    venue
        .submitted
        .lock()
        .unwrap()
        .push(json!({"earlier": true}));
    venue
        .book_unreadable_after_submit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        sweep(&venue, &btc_record()).await.unwrap_err(),
        "open_orders_unreadable"
    );
    assert_eq!(venue.submitted().len(), 1, "nothing new was sent");
    assert_eq!(
        recorded_status("open_orders_unreadable").1,
        Some("open_orders_unreadable")
    );
}

#[tokio::test]
async fn orders_orbit_did_not_place_are_never_swept() {
    // A flat account, but only other apps' orders rest: nothing is sent.
    let venue = btc_after_protect(vec![Ok(None)]);
    venue.book.lock().unwrap().retain(|r| r.oid >= 9);
    let rows = sweep(&venue, &btc_record()).await.unwrap();
    assert!(rows.is_empty(), "{rows:?}");
    assert!(venue.submitted().is_empty());
    assert_eq!(left(&venue), vec![9, 10]);

    // Nothing in Orbit's record (or only orders placed after the action):
    // nothing is read and nothing is sent.
    let venue = btc_after_protect(vec![Err("must not be read")]);
    let later = std::collections::BTreeMap::from([(0, ours(&[(7, NOW + 1)]))]);
    for placed in [Default::default(), later] {
        assert!(sweep(&venue, &placed).await.unwrap().is_empty());
    }
    assert!(venue.submitted().is_empty());
    assert_eq!(left(&venue), vec![7, 8, 9, 10]);
}

/// Nothing this flow persisted can stand in for a check. It reads no ledger row, no flag of its
/// own and no cached position or book. The one record it reads back is the placement record,
/// and only to narrow what the close cleanup may cancel, and to keep an entry about an open order
/// open (`nothing_older_open`).
#[test]
fn the_flow_never_reads_back_what_it_recorded() {
    let source = include_str!("protective_orders.rs");
    let production = source.split("\n#[cfg(test)]\n#[path").next().unwrap();
    for read in [
        "operations_of_kind",
        "operations_page",
        "operations_by_tx_hash",
        "pending_operations",
        "probe_operations",
        "get_operation",
        "replace_operation_if_unchanged",
        "get_flag",
        "last_good",
        "cache",
    ] {
        assert!(
            !production.contains(read),
            "the protective flow must not read `{read}`"
        );
    }
    assert_eq!(
        production.matches("record_operation(").count(),
        1,
        "one write, no reads"
    );
    // registry_read, each place by name. Add one only with its reason here:
    // 1. its definition;
    // 2. registry_add, which adds to what is there;
    // 3. the close cleanup, to narrow what it may cancel;
    // 4. settle_checked_leftovers, to keep an entry open while an order from its time may be. The
    //    open orders themselves are read from the venue, and an empty record settles nothing.
    assert_eq!(production.matches("registry_read(").count(), 4);
}

// ── used previews, lock map ───────────────────────────────────────────────────

/// A preview is bound to its Safe, its operator and its chain.
#[tokio::test]
async fn a_preview_id_from_one_safe_never_confirms_on_another() {
    let mut on_a = Fake::long("2.5", "45");
    // A second operator is registered too, so the id is what refuses.
    on_a.agents = Ok(vec![
        registered()[0].clone(),
        ExtraAgent {
            address: Address::repeat_byte(0x0e),
            ..registered()[0].clone()
        },
    ]);
    let on_b = Fake::long("2.5", "45"); // an identical position on another Safe
    let a = authority(declared(None), &open_gates);
    let mut b = authority(declared(None), &open_gates);
    b.account = Address::repeat_byte(0x5b);
    let agreed = preview(&on_a, &a, &request(Some("38"), None))
        .await
        .unwrap();
    let (_d, nonces) = nonces();
    let why = place(
        &on_b,
        &b,
        &request(Some("38"), None),
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    assert!(on_b.submitted().is_empty());
    // Another operator, or another chain: the same.
    for (operator, chain) in [(Address::repeat_byte(0x0e), 999), (operator(), 1)] {
        let mut other = authority(declared(None), &open_gates);
        other.operator = operator;
        other.chain_id = chain;
        let why = place(
            &on_a,
            &other,
            &request(Some("38"), None),
            &agreed.id,
            &spent(),
            &key(),
            &nonces,
        )
        .await
        .unwrap_err();
        assert_eq!(why.state, "changed", "{operator} {chain}");
    }
    assert!(on_a.submitted().is_empty());
}

#[tokio::test]
async fn a_cancel_preview_from_one_safe_never_confirms_on_another() {
    let on_a = Fake::long("2.5", "45");
    let on_b = Fake::long("2.5", "45");
    on_a.book.lock().unwrap().push(resting_stop(7));
    on_b.book.lock().unwrap().push(resting_stop(7));
    let a = authority(Ok(None), &open_gates);
    let mut b = authority(Ok(None), &open_gates);
    b.account = Address::repeat_byte(0x5b);
    let agreed = cancel_preview(&on_a, &a, "HYPE", Which::Both)
        .await
        .unwrap();
    let (_d, nonces) = nonces();
    let why = cancel(
        &on_b,
        &b,
        "HYPE",
        Which::Both,
        &agreed.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "changed");
    assert!(on_b.submitted().is_empty());
}

/// A preview is spent the moment a send is attempted, whatever came of it,
/// and the record survives a restart. Even with a book that never shows the
/// first order, the same id never sends twice.
#[tokio::test]
async fn a_used_preview_is_refused_even_when_the_book_lags_and_after_a_restart() {
    let mut venue = Fake::long("2.5", "45");
    venue.on_submit = Box::new(|_, _| {}); // the book never shows it
    let auth = authority(declared(None), &open_gates);
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("hyperliquid").join("spent-previews.json");
    let (_d, nonces) = nonces();
    let agreed = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    let first = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &agreed.id,
        &SpentPreviews::at(record.clone()),
        &key(),
        &nonces,
    )
    .await
    .unwrap();
    assert_eq!(first.state, "not_in_place");
    // A restart: a new handle on the same record.
    let again = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &agreed.id,
        &SpentPreviews::at(record.clone()),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(again.state, "already_used");
    assert_eq!(
        again.sentence,
        "This preview was already used, so Orbit did nothing. Check its result, or preview again."
    );
    assert_eq!(venue.orders_sent(), 1, "never sent twice");
    // An unconfirmed send spends it too.
    let venue = Fake::long("2.5", "45");
    *venue.reply.lock().unwrap() = vec![Err("timed out".into())];
    let record = dir.path().join("hyperliquid").join("spent-previews-2.json");
    let p = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    let out = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &p.id,
        &SpentPreviews::at(record.clone()),
        &key(),
        &nonces,
    )
    .await
    .unwrap();
    assert_eq!(out.state, "unconfirmed");
    let why = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &p.id,
        &SpentPreviews::at(record.clone()),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "already_used");
    assert_eq!(venue.orders_sent(), 1);
    // Cancels are spent the same way.
    let mut venue = Fake::long("2.5", "45");
    venue.on_submit = Box::new(|_, _| {});
    venue.book.lock().unwrap().push(resting_stop(7));
    let auth = authority(Ok(None), &open_gates);
    let record = dir.path().join("hyperliquid").join("spent-previews-3.json");
    let p = cancel_preview(&venue, &auth, "HYPE", Which::Both)
        .await
        .unwrap();
    let out = cancel(
        &venue,
        &auth,
        "HYPE",
        Which::Both,
        &p.id,
        &SpentPreviews::at(record.clone()),
        &key(),
        &nonces,
    )
    .await
    .unwrap();
    assert_eq!(out.state, "still_resting");
    let why = cancel(
        &venue,
        &auth,
        "HYPE",
        Which::Both,
        &p.id,
        &SpentPreviews::at(record.clone()),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "already_used");
    assert_eq!(venue.submitted().len(), 1);
}

/// Each preview gets its own id, so the same request made again later is
/// not mistaken for a used one.
#[tokio::test]
async fn the_same_request_previewed_again_gets_a_fresh_id() {
    let venue = Fake::long("2.5", "45");
    let t = std::sync::atomic::AtomicU64::new(NOW);
    let ticking = || t.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let mut auth = authority(declared(None), &open_gates);
    auth.now = &ticking;
    let first = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    let second = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert_ne!(first.id, second.id);
    let (_d, nonces) = nonces();
    let out = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &first.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap();
    assert_eq!(out.state, "placed");
    // A malformed id is simply not this preview.
    for bad in ["", "-", "x-0xabc", "0x1234"] {
        let why = place(
            &venue,
            &auth,
            &request(Some("38"), None),
            bad,
            &spent(),
            &key(),
            &nonces,
        )
        .await
        .unwrap_err();
        assert_eq!(why.state, "changed", "{bad}");
    }
}

/// If Orbit cannot record that a preview was used, it sends nothing.
#[tokio::test]
async fn a_preview_whose_use_cannot_be_recorded_sends_nothing() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(None), &open_gates);
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("spent.json");
    std::fs::create_dir(&record).unwrap(); // a directory where the record should be
    let (_d, nonces) = nonces();
    let p = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    let why = place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &p.id,
        &SpentPreviews::at(record),
        &key(),
        &nonces,
    )
    .await
    .unwrap_err();
    assert_eq!(why.state, "not_recorded");
    assert!(venue.submitted().is_empty());
}

/// The per-market lock map drops entries nobody holds.
#[tokio::test]
async fn idle_market_locks_are_dropped() {
    let mut auth = authority(declared(None), &open_gates);
    auth.account = Address::repeat_byte(0x01);
    let venue = Fake::long("2.5", "45");
    let (_d, nonces) = nonces();
    let p = preview(&venue, &auth, &request(Some("38"), None))
        .await
        .unwrap();
    place(
        &venue,
        &auth,
        &request(Some("38"), None),
        &p.id,
        &spent(),
        &key(),
        &nonces,
    )
    .await
    .unwrap();
    // Any later lock call prunes idle entries.
    drop(market_lock(Address::repeat_byte(0x02), "BTC"));
    assert!(!market_lock_is_listed(Address::repeat_byte(0x01), "HYPE"));
    let held = market_lock(Address::repeat_byte(0x03), "ETH");
    let _guard = held.lock().await;
    drop(market_lock(Address::repeat_byte(0x02), "BTC"));
    assert!(
        market_lock_is_listed(Address::repeat_byte(0x03), "ETH"),
        "a held lock stays"
    );
}

// ── the stop-loss allowance, its order and its source ─────────────────────────

#[test]
fn the_stop_loss_allowance_is_this_order_then_the_owner_then_the_package() {
    use super::{SlippageSource as S, StopSlippage as St, stop_slippage};
    let at = |bps, source| Some(St { bps, source });
    assert_eq!(
        stop_slippage(Some(100), Some(200), Some(300), None),
        at(100, S::ThisOrder)
    );
    assert_eq!(
        stop_slippage(None, Some(200), Some(300), None),
        at(200, S::Owner)
    );
    assert_eq!(
        stop_slippage(None, None, Some(300), None),
        at(300, S::Package)
    );
    assert_eq!(
        stop_slippage(Some(100), None, None, None),
        at(100, S::ThisOrder)
    );
    assert_eq!(
        stop_slippage(None, Some(200), None, None),
        at(200, S::Owner)
    );
    assert_eq!(
        stop_slippage(None, None, None, None),
        None,
        "Orbit adds none"
    );
    // The unlisted-market default comes last, after the owner's.
    assert_eq!(
        stop_slippage(None, None, None, Some(100)),
        at(100, S::PackageUnlisted)
    );
    assert_eq!(
        stop_slippage(None, Some(200), None, Some(100)),
        at(200, S::Owner)
    );
    assert_eq!(
        stop_slippage(Some(150), Some(200), None, Some(100)),
        at(150, S::ThisOrder)
    );
}

#[tokio::test]
async fn each_source_of_the_stop_loss_allowance_is_named_in_the_words() {
    let venue = Fake::long("2.5", "45");
    let words = |owner: Option<u32>, package: Option<u32>, order: Option<u32>| {
        let venue = &venue;
        async move {
            let mut auth = authority(declared(package), &open_gates);
            auth.owner_stop_slippage_bps = owner;
            let mut req = request(Some("38"), None);
            req.stop_market_slippage_bps = order;
            let p = preview(venue, &auth, &req).await.unwrap();
            (
                p.in_words,
                p.orders[0].worst_price().map(|w| w.as_str().to_owned()),
                p.id,
            )
        }
    };
    // The package's suggestion alone.
    let (w, worst, package_id) = words(None, Some(500), None).await;
    assert!(
        w.contains("at market (worst $36.10, 5% past the trigger: the package's suggestion)"),
        "{w}"
    );
    assert_eq!(worst.as_deref(), Some("36.1"));
    // The owner's setting comes before it.
    let (w, _, owner_id) = words(Some(200), Some(500), None).await;
    assert!(w.contains("2% past the trigger: your setting)"), "{w}");
    // The agent's value for this order comes before both.
    let (w, _, order_id) = words(Some(200), Some(500), Some(150)).await;
    assert!(
        w.contains("1.5% past the trigger: set for this order)"),
        "{w}"
    );
    // None set: today's limit at the trigger, in today's words.
    let (w, worst, _) = words(None, None, None).await;
    assert_eq!(worst, None, "a limit at the trigger");
    assert!(
        w.contains("sell your whole 2.5 HYPE long at $38.00 or better. If the price moves past $38.00 quickly, it may not fill."),
        "{w}"
    );
    // A different allowance or source is a different preview.
    assert_ne!(package_id, owner_id);
    assert_ne!(owner_id, order_id);
}

#[tokio::test]
async fn a_per_order_allowance_is_checked_and_belongs_to_a_stop_loss() {
    let venue = Fake::long("2.5", "45");
    let auth = authority(declared(None), &open_gates);
    for bad in [0, 10_000] {
        let mut req = request(Some("38"), None);
        req.stop_market_slippage_bps = Some(bad);
        let why = preview(&venue, &auth, &req).await.unwrap_err();
        assert_eq!(why.state, "bad_slippage", "{bad}");
    }
    let mut req = request(None, Some("52"));
    req.stop_market_slippage_bps = Some(100);
    let why = preview(&venue, &auth, &req).await.unwrap_err();
    assert_eq!(why.state, "bad_slippage");
    // A take-profit alone takes no allowance from anywhere.
    let mut auth = authority(declared(Some(500)), &open_gates);
    auth.owner_stop_slippage_bps = Some(200);
    let p = preview(&venue, &auth, &request(None, Some("52")))
        .await
        .unwrap();
    assert_eq!(p.orders[0].worst_price(), None);
}

#[test]
fn the_stop_loss_allowance_lines_and_schema_name_the_unit_and_the_order() {
    use super::{SlippageSource as S, StopSlippage as St, stop_slippage_words};
    assert_eq!(
        stop_slippage_words(Some(St {
            bps: 250,
            source: S::Owner
        })),
        "A stop-loss sells at market once triggered, at most 2.5% past its trigger price (your setting)."
    );
    assert!(
        stop_slippage_words(Some(St {
            bps: 500,
            source: S::Package
        }))
        .contains("(the package's suggestion)")
    );
    assert!(stop_slippage_words(None).starts_with("A stop-loss is a limit at its trigger price"));
    let schema = |tool: &str| {
        serde_json::to_string(
            &*crate::tools::Service::tool_descriptor(tool)
                .unwrap()
                .input_schema,
        )
        .unwrap()
    };
    let desc = |tool: &str| {
        crate::tools::Service::tool_descriptor(tool)
            .unwrap()
            .description
            .unwrap()
            .to_string()
    };
    let protect = schema("protect_position");
    assert!(protect.contains("stop_market_slippage_bps"), "{protect}");
    assert!(
        protect.contains("basis points of the trigger price"),
        "{protect}"
    );
    assert!(
        protect.contains("owner's setting, then the package's"),
        "{protect}"
    );
    let d = desc("protect_position");
    assert!(d.contains("stop_market_slippage_bps"), "{d}");
    assert!(
        d.contains("owner's setting (set_stop_loss_slippage) applies, then the package's"),
        "{d}"
    );
    assert!(schema("set_stop_loss_slippage").contains("basis points of the trigger price"));
    assert!(desc("get_stop_loss_slippage").contains("basis points of the trigger price"));
}

#[test]
fn the_owners_allowance_is_kept_cleared_and_never_read_past_when_unreadable() {
    use super::{owner_stop_slippage, save_owner_stop_slippage};
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(owner_stop_slippage(dir.path(), safe()), Ok(None));
    save_owner_stop_slippage(dir.path(), safe(), Some(250)).unwrap();
    assert_eq!(owner_stop_slippage(dir.path(), safe()), Ok(Some(250)));
    assert!(save_owner_stop_slippage(dir.path(), safe(), Some(0)).is_err());
    save_owner_stop_slippage(dir.path(), safe(), None).unwrap();
    assert_eq!(owner_stop_slippage(dir.path(), safe()), Ok(None));
    std::fs::write(
        dir.path()
            .join("hyperliquid")
            .join(format!("stop-loss-slippage-{:x}.json", safe())),
        "{",
    )
    .unwrap();
    assert!(
        owner_stop_slippage(dir.path(), safe()).is_err(),
        "unreadable is not unset"
    );
}

#[tokio::test]
async fn the_owner_sets_the_allowance_from_chat_and_the_read_names_its_source() {
    let dir = tempfile::tempdir().unwrap();
    let curator_key = Address::repeat_byte(0x77);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        let m = s.machines.get_mut("demo").unwrap();
        m.chain = "hyperevm".into();
        m.rootfile = Some(crate::settings::RootfileSource::Local(fixture));
        s.packages
            .trusted_curators
            .insert("orbit-test".into(), curator_key);
    })
    .await;
    let mut manifest = perp_template_with_field("orbit-test", curator_key);
    manifest.version = "0.1.6".into();
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    let address = svc.settings().machines["demo"].safe;
    let text = |r: CallToolResult| -> Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    };
    let get = || {
        svc.get_stop_loss_slippage(Parameters(GetStopLossSlippageArgs {
            safe: "demo".into(),
            expected_safe: address,
            expected_chain_id: 999,
        }))
    };
    let set = |bps: Option<u32>, clear: bool| {
        svc.set_stop_loss_slippage(Parameters(SetStopLossSlippageArgs {
            safe: "demo".into(),
            expected_safe: address,
            expected_chain_id: 999,
            stop_market_slippage_bps: bps,
            clear,
        }))
    };
    // The package's suggestion (this fixture declares 9999).
    let v = text(get().await.unwrap());
    assert_eq!(v["source"], "package", "{v}");
    assert_eq!(v["in_use_bps"], 9999);
    assert!(
        v["in_words"]
            .as_str()
            .unwrap()
            .contains("(the package's suggestion)"),
        "{v}"
    );
    // The owner's word, from chat.
    let v = text(set(Some(150), false).await.unwrap());
    assert_eq!(v["source"], "owner", "{v}");
    assert_eq!(v["in_use_bps"], 150);
    assert_eq!(v["changed"], true);
    assert!(
        v["in_words"]
            .as_str()
            .unwrap()
            .contains("1.5% past its trigger price (your setting)"),
        "{v}"
    );
    assert_eq!(text(get().await.unwrap())["source"], "owner");
    // Neither, both, or an unusable number change nothing.
    assert!(set(None, false).await.is_err());
    assert!(set(Some(100), true).await.is_err());
    assert!(set(Some(0), false).await.is_err());
    assert_eq!(text(get().await.unwrap())["in_use_bps"], 150);
    // Cleared: back to the package's suggestion.
    let v = text(set(None, true).await.unwrap());
    assert_eq!(v["source"], "package", "{v}");
    let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    let rows: Vec<&str> = audit
        .lines()
        .filter(|l| l.contains("set_stop_loss_slippage"))
        .collect();
    assert_eq!(rows.len(), 2, "{audit}");
    assert!(
        rows.iter().all(|r| r.contains("agent_on_owner_word")),
        "{audit}"
    );
    // Another chain's Safe is refused plainly.
    assert!(
        svc.get_stop_loss_slippage(Parameters(GetStopLossSlippageArgs {
            safe: "demo".into(),
            expected_safe: address,
            expected_chain_id: 8453,
        }))
        .await
        .is_err()
    );
}

// ── every market the Safe's root binds, not only the prototypes ───────────────

/// ETHFI on Hyperliquid.
const ETHFI: u32 = 121;

/// The position id Orbit's market binding gives a market it adds to a Safe
/// (`perp_markets::bind`).
fn bound_position_id(asset: u32) -> String {
    alloy::primitives::U256::from_be_bytes(
        alloy::primitives::keccak256(format!(
            "hyperliquid-native-market-v1:999:{:#x}:{asset}",
            safe()
        ))
        .0,
    )
    .to_string()
}

/// The harvest-only perps rootfile with ETHFI bound beside the prototypes
/// (`with_prototypes`) or alone: the HYPE prototype's instructions, at the
/// bound position id, committing to asset 121 instead of 159.
fn rootfile_binding_ethfi(with_prototypes: bool) -> String {
    let base = include_str!("../../tests/fixtures/hyperliquid-native-orders.root.toml");
    let hype_word = "\"0x000000000000000000000000000000000000000000000000000000000000009f\"";
    let ethfi_word = format!("\"{:#066x}\"", ETHFI);
    // Split into tables: a `[instructions…]` header and everything up to the
    // next one (its `[[…inputs_slots]]` included).
    let mut tables: Vec<String> = vec![];
    for line in base.lines() {
        if line.starts_with("[instructions.") || tables.is_empty() {
            tables.push(String::new());
        }
        let t = tables.last_mut().unwrap();
        t.push_str(line);
        t.push('\n');
    }
    let mut out = String::new();
    for t in &tables {
        let is_market = t.contains("perpetual (USDC margin)\"]");
        if with_prototypes || !is_market {
            out.push_str(t);
        }
        if t.contains("\"HYPE perpetual (USDC margin)\"") {
            assert!(t.contains(hype_word), "the HYPE word is in its state");
            out.push_str(
                &t.replace("HYPE perpetual", "ETHFI perpetual")
                    .replace("\"1103\"", &format!("\"{}\"", bound_position_id(ETHFI)))
                    .replace(hype_word, &ethfi_word),
            );
        }
    }
    out
}

async fn load_root(text: &str, dir: &std::path::Path) -> crate::instructions::InstructionLibrary {
    let path = dir.join("bound.root.toml");
    std::fs::write(&path, text).unwrap();
    crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
        .await
        .expect("the bound root loads")
}

/// The composed position `perp_markets::bind` makes for a bound market.
fn bound_position(asset: u32, source: &str) -> crate::compose::CaliberPosition {
    crate::compose::CaliberPosition {
        position_id: bound_position_id(asset),
        group_id: "0".into(),
        description: "ETHFI perpetual (USDC margin)".into(),
        instruction_key: "hyperliquid-perp".into(),
        vars: [
            ("asset".to_owned(), asset.to_string()),
            (
                "label".to_owned(),
                "ETHFI perpetual (USDC margin)".to_owned(),
            ),
            ("sz_scale_factor".to_owned(), "10".to_owned()),
        ]
        .into(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: vec![],
    }
}

fn ethfi(mark: &str) -> MarketFacts {
    MarketFacts {
        coin: "ETHFI".into(),
        asset: ETHFI,
        sz_decimals: 1,
        mark: WireDecimal::parse(mark).unwrap(),
    }
}

fn ethfi_long(size: &str, mark: &str) -> Fake {
    let venue = Fake::long(size, mark);
    *venue.market.lock().unwrap() = vec![Ok(Some(ethfi(mark)))];
    venue
}

fn ethfi_request(sl: &str) -> Request {
    Request {
        market: "ETHFI".into(),
        stop_loss: Some(sl.into()),
        take_profit: None,
        stop_market_slippage_bps: None,
    }
}

#[tokio::test]
async fn a_bound_market_counts_only_when_its_root_instructions_commit_to_its_asset() {
    let dir = tempfile::tempdir().unwrap();
    let lib = load_root(&rootfile_binding_ethfi(true), dir.path()).await;
    let src = crate::perp_markets::SOURCE;
    let got = bound_markets(&lib, &[bound_position(ETHFI, src)]);
    assert_eq!(
        got,
        vec![BoundMarket {
            package_id: crate::perp_markets::PACKAGE.into(),
            position_id: bound_position_id(ETHFI),
            asset: ETHFI,
        }]
    );
    // A composed position that claims another asset than the root commits
    // to is not a market of this root.
    let mut lying = bound_position(ETHFI, src);
    lying.vars.insert("asset".into(), "5".into());
    assert!(bound_markets(&lib, &[lying]).is_empty());
    // A position the root doesn't hold.
    let mut absent = bound_position(ETHFI, src);
    absent.position_id = "424242".into();
    assert!(bound_markets(&lib, &[absent]).is_empty());
    // From another package, or not a perp market position.
    assert!(bound_markets(&lib, &[bound_position(ETHFI, "package:someone/else")]).is_empty());
    let mut cash = bound_position(ETHFI, src);
    cash.instruction_key = "hyperliquid-cash".into();
    assert!(bound_markets(&lib, &[cash]).is_empty());
}

/// `prepare_perp_order` knows the markets the root binds under the trusted perps package, with
/// the same reader as the stop-loss; a market the root doesn't hold stays out.
#[tokio::test]
async fn prepare_perp_order_knows_every_market_the_root_binds() {
    use crate::tools::perp_order::{match_market, package_markets};
    let dir = tempfile::tempdir().unwrap();
    let curator_key = Address::repeat_byte(0x77);
    let pins = std::collections::BTreeMap::from([("orbit-test".to_owned(), curator_key)]);
    let mut m = perp_template_with_field("orbit-test", curator_key);
    m.metadata.integrations_ref = Some(crate::perp_markets::REVIEWED_SOURCE.into());
    let src = crate::perp_markets::SOURCE;
    let lib = load_root(&rootfile_binding_ethfi(true), dir.path()).await;
    let positions = [bound_position(ETHFI, src)];
    let coin_at = |a: u32| match a {
        0 => Some("BTC".to_owned()),
        ETHFI => Some("ETHFI".to_owned()),
        5 => Some("SOL".to_owned()),
        _ => None,
    };
    let listed = package_markets([&m], &pins, &lib, &[]);
    assert!(listed.iter().all(|x| x.asset != ETHFI), "listed only");
    let markets = package_markets([&m], &pins, &lib, &positions);
    let ethfi = match_market("ETHFI", &markets, coin_at).expect("the bound market is known");
    assert_eq!(ethfi.asset, ETHFI);
    assert_eq!(ethfi.sz_scale_factor, 10);
    assert!(ethfi.place_action.is_some() && ethfi.close_action.is_some());
    assert_eq!(markets.len(), listed.len() + 1);
    // A market the Safe's permissions don't include is still refused.
    let e = match_market("SOL", &markets, coin_at).unwrap_err();
    assert_eq!(e.state, "market_not_covered");
    // A bound market from an untrusted package, or one the root doesn't
    // commit to, adds nothing.
    assert_eq!(
        package_markets([&m], &Default::default(), &lib, &positions).len(),
        0
    );
    let mut lying = bound_position(ETHFI, src);
    lying.vars.insert("asset".into(), "5".into());
    assert_eq!(
        package_markets([&m], &pins, &lib, &[lying]).len(),
        listed.len()
    );
}

#[tokio::test]
async fn a_market_the_root_binds_is_covered_and_one_it_does_not_bind_stays_refused() {
    let dir = tempfile::tempdir().unwrap();
    let curator_key = Address::repeat_byte(0x77);
    let pins = std::collections::BTreeMap::from([("orbit-test".to_owned(), curator_key)]);
    let m = perp_template_with_field("orbit-test", curator_key);
    let src = crate::perp_markets::SOURCE;
    for with_prototypes in [true, false] {
        let lib = load_root(&rootfile_binding_ethfi(with_prototypes), dir.path()).await;
        let bound = bound_markets(&lib, &[bound_position(ETHFI, src)]);
        let (d, cov) = trusted_declaration([&m], &pins, &lib.rooted_position_ids(), &bound);
        assert!(matches!(d, Ok(Some(_))), "{with_prototypes}: {d:?}");
        if with_prototypes {
            assert_eq!(cov.assets, vec![0, 1, ETHFI, 159]);
        } else {
            // A root with only bound markets still trusts the package.
            assert_eq!(cov.assets, vec![ETHFI]);
        }
        assert_eq!(cov.listed, vec![0, 1, 159], "ETHFI is bound, not listed");
    }
    // A bound market from another package's source never counts for this
    // one, and neither does one whose position is not in the root.
    let lib = load_root(&rootfile_binding_ethfi(false), dir.path()).await;
    let foreign = vec![BoundMarket {
        package_id: "someone/else".into(),
        position_id: bound_position_id(ETHFI),
        asset: ETHFI,
    }];
    let (d, cov) = trusted_declaration([&m], &pins, &lib.rooted_position_ids(), &foreign);
    assert_eq!((d, cov.assets), (Ok(None), vec![]));
    let unrooted = vec![BoundMarket {
        package_id: crate::perp_markets::PACKAGE.into(),
        position_id: "424242".into(),
        asset: 5,
    }];
    let (_, cov) = trusted_declaration([&m], &pins, &lib.rooted_position_ids(), &unrooted);
    assert!(!cov.assets.contains(&5));
}

/// A HyperEVM Safe whose root binds ETHFI (asset 121), with an open ETHFI long, previews
/// `protect_position` and never gets `market_not_covered`. The Service derives the coverage from
/// its own loaded root and the composition stored for exactly that root.
#[tokio::test]
async fn a_safe_whose_root_binds_ethfi_previews_its_stop_loss() {
    let dir = tempfile::tempdir().unwrap();
    let curator_key = Address::repeat_byte(0x77);
    let root_path = dir.path().join("ethfi.root.toml");
    std::fs::write(&root_path, rootfile_binding_ethfi(true)).unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        let m = s.machines.get_mut("demo").unwrap();
        m.chain = "hyperevm".into();
        m.rootfile = Some(crate::settings::RootfileSource::Local(root_path.clone()));
        s.packages
            .trusted_curators
            .insert("orbit-test".into(), curator_key);
    })
    .await;
    let mut manifest = perp_template_with_field("orbit-test", curator_key);
    manifest.version = "0.1.6".into();
    if let Some(p) = manifest
        .chains
        .get_mut("999")
        .unwrap()
        .protective_orders
        .as_mut()
    {
        p.market_slippage_bps = Some(500);
        p.unlisted_market_slippage_bps = Some(100);
    }
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    // Before Orbit has the composition for this root, only the prototypes.
    let (_, before) = svc.protective_declared("demo");
    assert_eq!(before.assets, vec![0, 1, 159]);

    let root = svc.libraries().get("demo").unwrap().root();
    let state = svc.settings().state_dir();
    let doc = crate::compose::CaliberDoc {
        chain_id: 999,
        caliber_address: format!("{:#x}", safe()),
        positions: vec![bound_position(ETHFI, crate::perp_markets::SOURCE)],
        package_config: Default::default(),
    };
    crate::compose::store_caliber(
        &state,
        "demo",
        &crate::compose::StoredCaliber {
            produced_root: format!("{root:?}"),
            integrations_ref: crate::perp_markets::REVIEWED_SOURCE.into(),
            doc: doc.clone(),
        },
    )
    .unwrap();
    let (declared, coverage) = svc.protective_declared("demo");
    assert!(matches!(declared, Ok(Some(_))), "{declared:?}");
    assert_eq!(coverage.assets, vec![0, 1, ETHFI, 159]);
    assert!(!coverage.listed.contains(&ETHFI));

    let mut auth = authority(declared, &open_gates);
    auth.covered_assets = coverage.assets;
    auth.listed_assets = coverage.listed;
    let venue = ethfi_long("14.5", "0.50");
    let p = preview(&venue, &auth, &ethfi_request("0.43"))
        .await
        .expect("ETHFI is protected, never market_not_covered");
    assert_eq!(p.asset, ETHFI);
    assert!(
        p.in_words
            .contains("1% past the trigger: the package's default for markets it doesn't list)"),
        "{}",
        p.in_words
    );

    // A composition stored for another root never widens this one.
    crate::compose::store_caliber(
        &state,
        "demo",
        &crate::compose::StoredCaliber {
            produced_root: format!("{:?}", alloy::primitives::B256::repeat_byte(0x11)),
            integrations_ref: crate::perp_markets::REVIEWED_SOURCE.into(),
            doc,
        },
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(state.join("calibers").join("by-root"));
    assert_eq!(svc.protective_declared("demo").1.assets, vec![0, 1, 159]);
}

#[tokio::test]
async fn an_unlisted_market_takes_the_packages_unlisted_default_and_a_listed_one_never_does() {
    let both = |listed: Option<u32>, unlisted: Option<u32>| {
        Ok(Some(ProtectiveOrders {
            kinds: vec!["tp".into(), "sl".into()],
            reduce_only: true,
            grouping: "positionTpsl".into(),
            market_slippage_bps: listed,
            unlisted_market_slippage_bps: unlisted,
        }))
    };
    let ethfi_auth = |d| {
        let mut a = authority(d, &open_gates);
        a.covered_assets = vec![0, 1, ETHFI, 159];
        a
    };
    // Unlisted: the package's default for it, named as such.
    let p = preview(
        &ethfi_long("14.5", "0.50"),
        &ethfi_auth(both(Some(500), Some(100))),
        &ethfi_request("0.43"),
    )
    .await
    .unwrap();
    assert!(
        p.in_words
            .contains("1% past the trigger: the package's default for markets it doesn't list)"),
        "{}",
        p.in_words
    );
    // Without that default: a limit at the trigger, never the listed value.
    let p = preview(
        &ethfi_long("14.5", "0.50"),
        &ethfi_auth(both(Some(500), None)),
        &ethfi_request("0.43"),
    )
    .await
    .unwrap();
    assert_eq!(p.orders[0].worst_price(), None, "{}", p.in_words);
    // The owner's setting comes before the package's default.
    let mut auth = ethfi_auth(both(None, Some(100)));
    auth.owner_stop_slippage_bps = Some(250);
    let p = preview(&ethfi_long("14.5", "0.50"), &auth, &ethfi_request("0.43"))
        .await
        .unwrap();
    assert!(p.in_words.contains("2.5% past the trigger: your setting)"));
    // A listed market (HYPE) keeps the listed value, or a limit without it.
    let auth = ethfi_auth(both(Some(500), Some(100)));
    let p = preview(&Fake::long("2.5", "45"), &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert!(
        p.in_words
            .contains("5% past the trigger: the package's suggestion)")
    );
    let auth = ethfi_auth(both(None, Some(100)));
    let p = preview(&Fake::long("2.5", "45"), &auth, &request(Some("38"), None))
        .await
        .unwrap();
    assert_eq!(p.orders[0].worst_price(), None, "{}", p.in_words);
}

#[test]
fn the_unlisted_default_line_is_added_only_when_it_differs() {
    use super::{SlippageSource as S, StopSlippage as St, unlisted_slippage_words};
    assert_eq!(
        unlisted_slippage_words(Some(St {
            bps: 100,
            source: S::PackageUnlisted
        })),
        "On markets the package doesn't list, it sells at market at most 1% past its trigger price (the package's default for markets it doesn't list)."
    );
    assert!(unlisted_slippage_words(None).contains("limit at its trigger price"));
    assert_eq!(
        serde_json::to_value(S::PackageUnlisted).unwrap(),
        json!("package_unlisted")
    );
}

/// With no signer to cancel with, an after-action row is only for an order Orbit placed that is
/// still open; the rows that only said "didn't check" are the ones a later empty book settles.
#[test]
fn an_after_action_row_needs_a_leftover_order_of_ours() {
    let close_ms = 1_000;
    let mut placed: std::collections::BTreeMap<u32, Placed> = Default::default();
    placed.entry(7).or_default().insert(41, 500);
    // Placed after the close: never ours to cancel.
    placed.entry(7).or_default().insert(42, 1_500);
    assert!(!leftover_ours(&placed, close_ms, &[]), "an empty book");
    assert!(
        !leftover_ours(&placed, close_ms, &[resting_stop(99)]),
        "someone else's order"
    );
    assert!(!leftover_ours(&placed, close_ms, &[resting_stop(42)]));
    assert!(leftover_ours(&placed, close_ms, &[resting_stop(41)]));

    let op = |id: &str, status: &str, code: Option<&str>| crate::indexer::store::OperationRow {
        id: id.into(),
        machine: "hl".into(),
        kind: "hyperliquid_protective_order".into(),
        status: status.into(),
        reason_code: code.map(str::to_string),
        reason: None,
        remediation: None,
        tx_hash: None,
        detail_json: "{}".into(),
        created_unix: 1,
        updated_unix: 1,
    };
    let missing = crate::reliability::status::PRECONDITION_MISSING;
    assert!(crate::reliability::unchecked_sweep(
        &op("hl-close-unprotect-1-all", missing, Some("stopped")),
        "hl"
    ));
    assert!(crate::reliability::unchecked_sweep(
        &op(
            "hl-close-unprotect-1-all",
            missing,
            Some("signer_not_registered")
        ),
        "hl"
    ));
    // Another Safe, another outcome, or another kind of row: untouched.
    assert!(!crate::reliability::unchecked_sweep(
        &op("hl-close-unprotect-1-all", missing, Some("stopped")),
        "b"
    ));
    assert!(!crate::reliability::unchecked_sweep(
        &op("hl-close-unprotect-1-7", missing, Some("busy")),
        "hl"
    ));
    assert!(!crate::reliability::unchecked_sweep(
        &op("hl-protect-1", missing, Some("stopped")),
        "hl"
    ));
}

/// The settle itself: only the "didn't check" rows of that Safe.
#[test]
fn an_empty_book_settles_only_the_rows_that_said_orbit_didnt_check() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
    let row = |id: &str, machine: &str, code: &str| crate::indexer::store::OperationRow {
        id: id.into(),
        machine: machine.into(),
        kind: "hyperliquid_protective_order".into(),
        status: crate::reliability::status::PRECONDITION_MISSING.into(),
        reason_code: Some(code.into()),
        reason: Some("x".into()),
        remediation: None,
        tx_hash: None,
        detail_json: "{}".into(),
        created_unix: 1,
        updated_unix: 1,
    };
    store
        .record_operation(&row("hl-close-unprotect-1-all", "hl", "stopped"))
        .unwrap();
    store
        .record_operation(&row("hl-close-unprotect-2-all", "other", "stopped"))
        .unwrap();
    store
        .record_operation(&row("hl-close-unprotect-3-7", "hl", "busy"))
        .unwrap();
    crate::reliability::settle_unchecked_sweeps(&store, "hl");
    let status = |id: &str| store.get_operation(id).unwrap().unwrap().status;
    assert_eq!(status("hl-close-unprotect-1-all"), "settled");
    assert_eq!(
        crate::reliability::disposition(&status("hl-close-unprotect-1-all")),
        "silent"
    );
    assert_eq!(status("hl-close-unprotect-2-all"), "precondition_missing");
    assert_eq!(status("hl-close-unprotect-3-7"), "precondition_missing");
}

// ── HIP-3 markets (declared dexes) ──────────────────────────────────────────

/// xyz:NVDA, asset 110002 (100000 + dex 1 × 10000 + index 2), 3 size decimals.
fn nvda(mark: &str) -> MarketFacts {
    MarketFacts {
        coin: "xyz:NVDA".into(),
        asset: 110_002,
        sz_decimals: 3,
        mark: WireDecimal::parse(mark).unwrap(),
    }
}

/// [`honest`], with the orders it places resting on xyz:NVDA.
fn honest_on_nvda() -> Box<dyn Fn(&Value, &mut Vec<OpenRow>) + Send + Sync> {
    let inner = honest();
    Box::new(move |body, book| {
        let before = book.len();
        inner(body, book);
        for r in book.iter_mut().skip(before) {
            r.coin = "xyz:NVDA".into();
        }
    })
}

fn nvda_long(size: &str, mark: &str) -> Fake {
    let mut f = Fake::long(size, mark);
    f.market = Mutex::new(vec![Ok(Some(nvda(mark)))]);
    f.on_submit = honest_on_nvda();
    f
}

fn hip3_authority<'a>(gates: &'a (dyn Fn() -> Result<(), Refusal> + Send + Sync)) -> Authority<'a> {
    let mut a = authority(declared(Some(100)), gates);
    a.covered_assets.push(110_002);
    a
}

#[test]
fn a_hip3_market_is_named_dex_colon_coin_and_nothing_looser() {
    assert_eq!(coin_of("xyz:NVDA").as_deref(), Some("xyz:NVDA"));
    assert_eq!(coin_of("XYZ:nvda-perp").as_deref(), Some("xyz:NVDA"));
    assert_eq!(coin_of(" xyz:XYZ100 ").as_deref(), Some("xyz:XYZ100"));
    for bad in [
        "xyz:",
        ":NVDA",
        "x-y:NVDA",
        "xyz:NV:DA",
        "xyz:NV DA",
        "1xyz:NVDA",
    ] {
        assert_eq!(coin_of(bad), None, "{bad}");
    }
    assert_eq!(coin_of("hype-perp").as_deref(), Some("HYPE"));
    assert_eq!(dex_of_coin("xyz:NVDA"), "xyz");
    assert_eq!(dex_of_coin("HYPE"), "");
}

#[tokio::test]
async fn protection_on_a_declared_hip3_market_reads_and_places_on_its_own_dex() {
    let venue = nvda_long("1.5", "180");
    let auth = hip3_authority(&open_gates);
    let mut req = request(Some("170"), Some("200"));
    req.market = "xyz:NVDA".into();
    let p = preview(&venue, &auth, &req).await.unwrap();
    assert!(p.in_words.contains("xyz:NVDA"), "{}", p.in_words);
    let (_d, nonces) = nonces();
    let out = place(&venue, &auth, &req, &p.id, &spent(), &key(), &nonces)
        .await
        .unwrap();
    assert_eq!(out.state, "placed", "{:?}", out.legs);
    let sent = venue.submitted();
    for o in sent[0]["action"]["orders"].as_array().unwrap() {
        assert_eq!(o["a"], 110_002, "the HIP-3 asset id");
        assert_eq!(o["r"], true);
    }
    // Every book read named the market's dex; none read the default dex for it.
    let read = venue.dexes_read.lock().unwrap().clone();
    assert!(
        !read.is_empty() && read.iter().all(|d| d == "xyz"),
        "{read:?}"
    );
    // The cancel finds the orders on that dex too.
    let c = cancel_preview(&venue, &auth, "xyz:NVDA", Which::Both)
        .await
        .unwrap();
    assert_eq!(c.rows.len(), 2);
}

#[tokio::test]
async fn a_hip3_market_outside_the_permissions_is_refused_plainly() {
    let venue = nvda_long("1.5", "180");
    // The default authority covers only the default-dex markets.
    let auth = authority(declared(Some(100)), &open_gates);
    let mut req = request(Some("170"), None);
    req.market = "xyz:NVDA".into();
    let why = preview(&venue, &auth, &req).await.unwrap_err();
    assert_eq!(why.state, "market_not_covered");
    assert!(why.sentence.contains("xyz:NVDA"), "{}", why.sentence);
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn without_orbits_signer_a_hip3_market_is_refused_with_the_signer_step() {
    let mut venue = nvda_long("1.5", "180");
    venue.agents = Ok(vec![]);
    let auth = hip3_authority(&open_gates);
    let mut req = request(Some("170"), None);
    req.market = "xyz:NVDA".into();
    let why = preview(&venue, &auth, &req).await.unwrap_err();
    assert_eq!(why.state, "signer_not_registered");
    assert!(
        why.next
            .as_deref()
            .is_some_and(|n| n.contains("prepare_hyperliquid_signer")),
        "{why:?}"
    );
    assert!(venue.submitted().is_empty());
}

#[tokio::test]
async fn the_sweep_book_covers_every_dex_orbit_placed_on() {
    let venue = Fake::long("1", "45");
    venue.book.lock().unwrap().push({
        let mut r = resting_stop(7);
        r.coin = "xyz:NVDA".into();
        r
    });
    venue.book.lock().unwrap().push(resting_stop(8));
    let book = open_orders_across(&venue, [159, 110_002]).await.unwrap();
    assert_eq!(book.len(), 2);
    assert_eq!(
        *venue.dexes_read.lock().unwrap(),
        vec!["".to_string(), "xyz".into()]
    );
    // Default-dex assets only: one read.
    venue.dexes_read.lock().unwrap().clear();
    assert_eq!(open_orders_across(&venue, [159]).await.unwrap().len(), 1);
    assert_eq!(*venue.dexes_read.lock().unwrap(), vec![String::new()]);
}

/// An open alert with its stop file missing (the stop write failed): the check holds the key.
fn alert_without_stop(state: &std::path::Path, safe: Address) {
    let foreign = crate::hl_monitor::Foreign {
        kind: "open_order".into(),
        coin: "BTC".into(),
        oid: Some(99),
        tid: None,
        side: Some("B".into()),
        size: Some("1".into()),
        price: None,
        time_ms: 5,
    };
    let w = crate::hl_monitor::Watch {
        machine: "demo".into(),
        foreign: vec![foreign],
        last_result: "alert".into(),
        ..Default::default()
    };
    crate::hl_monitor::save(state, safe, &w).unwrap();
    assert!(
        !crate::hl_agent::LocalStop::for_safe(state, safe).engaged(),
        "no stop file"
    );
}

/// Review T3 (L10): placing or cancelling a stop-loss asks the check too, so an open alert alone
/// refuses with `stopped`.
#[tokio::test]
async fn an_open_alert_without_a_stop_file_refuses_protective_orders() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.get_mut("demo").unwrap().chain = "hyperevm".into();
    })
    .await;
    let safe = svc.settings().machines["demo"].safe;
    alert_without_stop(&svc.settings().state_dir(), safe);
    for need_mandate in [true, false] {
        let why = svc.protective_gate("demo", safe, need_mandate).unwrap_err();
        assert_eq!(why.state, "stopped");
    }
}

/// Review T3 (L10): the cleanup after a close asks the check too: with an open alert and no stop
/// file it cancels nothing and records `stopped` while an order Orbit placed is still open.
#[tokio::test]
#[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
async fn an_open_alert_without_a_stop_file_stops_the_cleanup_after_a_close() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.get_mut("demo").unwrap().chain = "hyperevm".into();
    })
    .await;
    let safe = svc.settings().machines["demo"].safe;
    let state = svc.settings().state_dir();
    let now = crate::reads::hypercore::now();
    registry_add(&svc.placed_registry(safe), 0, &[7], now - 60_000).unwrap();
    alert_without_stop(&state, safe);
    let handler = |axum::Json(req): axum::Json<Value>| async move {
        let body = match req["type"].as_str() {
            Some("frontendOpenOrders") => json!([{
                "coin": "BTC", "oid": 7, "side": "A", "orderType": "Stop Market",
                "isTrigger": true, "triggerPx": "70000", "reduceOnly": true,
                "sz": "0.001", "timestamp": 1,
            }]),
            _ => json!(null),
        };
        (axum::http::StatusCode::OK, axum::Json(body))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let info = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().route("/", axum::routing::post(handler));
    let _server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _env = crate::reads::hypercore::INFO_URL_ENV
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &info) };
    svc.protection_sweep_after_action("demo", now).await;
    unsafe { std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL") };
    let rows = svc
        .inner
        .indexer
        .lock()
        .unwrap()
        .operations_of_kind("hyperliquid_protective_order")
        .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0]
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("signer is stopped")),
        "{rows:?}"
    );
    assert!(left_registered(&svc, safe), "nothing cancelled");
}

fn left_registered(svc: &crate::tools::Service, safe: Address) -> bool {
    registry_read(&svc.placed_registry(safe))
        .unwrap()
        .get(&0)
        .is_some_and(|p| p.contains_key(&7))
}

/// A pause doesn't hold back placing a stop-loss or take-profit (both reduce-only closes), but it
/// still holds back Orbit's own cancels, and the owner's stop switch holds back both.
#[tokio::test]
async fn the_pause_lets_closing_orders_through_but_the_stop_switch_never() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.get_mut("demo").unwrap().chain = "hyperevm".into();
        s.mcp.execution_paused = true;
    })
    .await;
    let safe = svc.settings().machines["demo"].safe;
    // Placing while paused: the pause is not the refusal (the mandate check after it may be).
    let placing = svc.protective_gate("demo", safe, true);
    assert!(
        placing.as_ref().err().is_none_or(|r| r.state != "paused"),
        "a reduce-only placement is not held back by the pause: {placing:?}"
    );
    // Cancelling while paused still refuses.
    assert_eq!(
        svc.protective_gate("demo", safe, false).unwrap_err().state,
        "paused"
    );
    // The owner's stop switch refuses placing whether or not execution is paused.
    crate::hl_agent::LocalStop::for_safe(&svc.settings().state_dir(), safe)
        .engage()
        .unwrap();
    for placing in [true, false] {
        assert_eq!(
            svc.protective_gate("demo", safe, placing)
                .unwrap_err()
                .state,
            "stopped"
        );
    }
}

/// The third case at the pause: anything that isn't a reduce-only close still waits while
/// paused. The protective path can't pack one (layer 1); the entry path's pause holds it.
#[test]
fn an_order_that_is_not_a_close_still_waits_while_paused() {
    assert!(crate::writes::execute::pause_binds(true, false));
    assert!(!crate::writes::execute::pause_binds(true, true));
}

#[path = "perp_stops_tests.rs"]
mod perp_stops_tests;
