//! "Needs you" from Orbit's records, in the owner's words.

use super::*;

struct Fixed;
impl Lookup for Fixed {
    fn amount(&self, _chain: &str, token: &str, raw: &str) -> Option<String> {
        if token != USDC {
            return None;
        }
        Some(format!("{} USDC", raw.parse::<u64>().ok()? / 1_000_000))
    }
    fn symbol(&self, _chain: &str, token: &str) -> Option<String> {
        (token == NVDA).then(|| "NVDAc".into())
    }
    fn action(&self, _machine: &str, name: &str) -> Option<(String, String)> {
        (name == "morpho.deposit.usdc").then(|| ("deposit".into(), "USDC".into()))
    }
}
const USDC: &str = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
const NVDA: &str = "0x1111111111111111111111111111111111111111";

fn review(
    id: &str,
    summary: Value,
    reason: &str,
    mode: &str,
    target: &str,
    created: i64,
) -> PendingConfirmation {
    PendingConfirmation {
        id: id.into(),
        machine: "base-safe".into(),
        call_spec_json: "{}".into(),
        summary_json: summary.to_string(),
        sim_json: "{}".into(),
        reason: reason.into(),
        initiator: "agent".into(),
        created_unix: created,
        expires_unix: created + 86_400,
        status: "pending".into(),
        result_json: None,
        mode: mode.into(),
        resolve_after: (mode == "veto_window").then_some(created + 600),
        target: target.into(),
    }
}

fn swap() -> Value {
    json!({"kind":"swap","order":{"input_token":USDC,"input_amount":"300000000","output_token":NVDA,"min_output_amount":"1","swapper_id":1}})
}

#[test]
fn a_swap_review_reads_as_a_sentence_and_keeps_its_record_for_details() {
    let item = review_item(
        &review(
            "pc_1",
            swap(),
            "notional 300 exceeds the review threshold 250 (veto window)",
            "veto_window",
            "mainnet",
            100,
        ),
        "base",
        &Fixed,
    );
    assert_eq!(item.title, "Swap 300 USDC for NVDAc");
    assert_eq!(
        item.detail.as_deref(),
        Some("Above your review line of $250 per action")
    );
    assert_eq!(item.network.as_deref(), Some("base"));
    assert_eq!(item.kind, "review");
    let r = item.review.unwrap();
    assert_eq!(
        (r.id.as_str(), r.mode.as_str(), r.resolve_after),
        ("pc_1", "veto_window", Some(700))
    );
    // The record is there, behind details; the title never carries it.
    assert_eq!(item.technical["action"]["order"]["swapper_id"], 1);
    assert!(!item.title.contains("swapper"));
}

#[test]
fn a_position_review_names_the_verb_and_token_from_the_library() {
    let s = json!({"kind":"manage_position","mgmt_action":"morpho.deposit.usdc","mgmt_params":{"amount":"40"}});
    let item = review_item(
        &review(
            "pc_2",
            s,
            "fresh risk changed",
            "explicit_approval",
            "mainnet",
            1,
        ),
        "base",
        &Fixed,
    );
    assert_eq!(item.title, "Put in USDC");
    assert_eq!(
        item.detail.as_deref(),
        Some("Something changed since your agent checked it")
    );
    // Unknown to the library: still plain.
    let s = json!({"kind":"manage_position","mgmt_action":"x.withdraw","mgmt_params":{}});
    assert_eq!(
        review_item(
            &review("pc_3", s, "", "explicit_approval", "mainnet", 1),
            "base",
            &Fixed
        )
        .title,
        "Take money out"
    );
}

#[test]
fn the_list_holds_reviews_first_then_signatures_then_notices_and_never_a_practice_run() {
    let store =
        std::sync::Mutex::new(IndexerStore::open(std::path::Path::new(":memory:")).unwrap());
    let now = 1_800_000_000;
    {
        let g = store.lock().unwrap();
        g.insert_pending(&review(
            "pc_late",
            swap(),
            "x",
            "explicit_approval",
            "mainnet",
            now - 10,
        ))
        .unwrap();
        g.insert_pending(&review(
            "pc_soon",
            swap(),
            "x",
            "veto_window",
            "mainnet",
            now - 100,
        ))
        .unwrap();
        g.insert_pending(&review(
            "pc_dev",
            swap(),
            "x",
            "veto_window",
            "dev",
            now - 50,
        ))
        .unwrap();
        g.insert_proposal(&MandateProposal {
            id: "mp_1".into(),
            machine: "base-safe".into(),
            mandate_toml: String::new(),
            diff_json: "{}".into(),
            created_unix: now - 5,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();
        g.insert_breaker_trip("base-safe", now - 30, "loss", "{}", true)
            .unwrap();
    }
    let chains = [("base-safe".to_string(), "base".to_string())]
        .into_iter()
        .collect();
    let items = collect(
        &store,
        std::path::Path::new("/nonexistent-orbit-state"),
        &chains,
        &Fixed,
        now,
    )
    .unwrap();
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "review:pc_soon",
            "review:pc_late",
            "proposal:mp_1",
            "breaker:base-safe"
        ]
    );
    assert_eq!(items[2].title, "Approve your agent’s new limits");
    assert_eq!(items[3].reset_safe.as_deref(), Some("base-safe"));
    assert!(
        items[3]
            .detail
            .as_deref()
            .unwrap()
            .contains("won’t restart by itself")
    );
}

#[test]
fn nothing_waiting_is_an_empty_list() {
    let store =
        std::sync::Mutex::new(IndexerStore::open(std::path::Path::new(":memory:")).unwrap());
    let chains = [("base-safe".to_string(), "base".to_string())]
        .into_iter()
        .collect();
    assert!(
        collect(
            &store,
            std::path::Path::new("/nonexistent-orbit-state"),
            &chains,
            &Fixed,
            1
        )
        .unwrap()
        .is_empty()
    );
}

/// What the owner signs from chat shows every
/// field of the stored call, or no signature is offered.
fn call(spec: Value) -> PendingConfirmation {
    let mut p = review(
        "pc_x",
        json!({}),
        "notional 400 exceeds the review threshold 250 (explicit approval)",
        "explicit_approval",
        "mainnet",
        1,
    );
    p.call_spec_json = spec.to_string();
    p
}

#[test]
fn a_raw_call_with_unknown_calldata_is_never_offered_for_a_signature() {
    let p = call(
        json!({"kind":"raw","to":"0x00000000000000000000000000000000000000aa","data":"0xa9059cbb0000","value":"0"}),
    );
    assert_eq!(review_terms(&p, "base", &Fixed), Err(NOT_FULLY_SHOWN));
    // A swap that carries only a quote reference can't be shown either.
    let q = call(json!({"kind":"swap","quote_id":"q1"}));
    assert_eq!(review_terms(&q, "base", &Fixed), Err(NOT_FULLY_SHOWN));
    // A plain value transfer is fully shown.
    let v = call(
        json!({"kind":"raw","to":"0x00000000000000000000000000000000000000aa","data":"0x","value":"5"}),
    );
    let lines = review_terms(&v, "base", &Fixed).unwrap();
    assert!(lines.contains(&"Value: 5 wei".to_string()), "{lines:?}");
}

#[test]
fn every_parameter_of_a_position_action_is_shown() {
    let p = call(
        json!({"kind":"manage_position","mgmt_action":"morpho.deposit.usdc",
        "mgmt_params":{"amount":"400000000","shares_amount":"77","on_behalf_of":"0x00000000000000000000000000000000000000bb"},
        "acct_action":"morpho.account.usdc","acct_params":{"market_id":"7"}}),
    );
    let lines = review_terms(&p, "base", &Fixed).unwrap();
    for want in [
        "Protocol: morpho",
        "Action: deposit USDC (morpho.deposit.usdc)",
        "amount: 400000000 (raw value)",
        "on behalf of: 0x00000000000000000000000000000000000000bb",
        // An amount not known to be in the action's token is raw.
        "shares amount: 77 (raw value)",
        "Accounting action: morpho.account.usdc",
        "Accounting market id: 7",
        "Limit: your review line is $250 per action; this is $400, $150 above it",
    ] {
        assert!(lines.iter().any(|l| l == want), "{want}: {lines:?}");
    }
}

#[test]
fn a_harvest_shows_its_swap_orders() {
    let p = call(
        json!({"kind":"harvest","action":"morpho.claim.usdc","params":{},
        "swap_orders":[{"swapper_id":3,"input_token":NVDA,"output_token":USDC,
            "input_amount":"9","min_output_amount":"5000000","data":"0x"}]}),
    );
    let lines = review_terms(&p, "base", &Fixed).unwrap();
    for want in [
        "Swap 1: route (swapper id) 3",
        format!("Swap 1: gives token {NVDA}").as_str(),
        "Swap 1: gives 9 (raw value)",
        format!("Swap 1: receives token {USDC}").as_str(),
        "Swap 1: receives at least 5 USDC",
    ] {
        assert!(lines.iter().any(|l| l == want), "{want}: {lines:?}");
    }
}

#[test]
fn a_swap_order_with_calldata_or_an_unknown_key_is_refused() {
    let order = |extra: Value| {
        let mut o = json!({"swapper_id":3,"input_token":NVDA,"output_token":USDC,
            "input_amount":"9","min_output_amount":"5000000","data":"0x"});
        for (k, v) in extra.as_object().unwrap() {
            o[k] = v.clone();
        }
        call(json!({"kind":"harvest","action":"morpho.claim.usdc","params":{},"swap_orders":[o]}))
    };
    assert!(review_terms(&order(json!({})), "base", &Fixed).is_ok());
    assert_eq!(
        review_terms(&order(json!({"data":"0xdeadbeef"})), "base", &Fixed),
        Err(NOT_FULLY_SHOWN)
    );
    assert_eq!(
        review_terms(&order(json!({"referrer":"0x01"})), "base", &Fixed),
        Err(NOT_FULLY_SHOWN)
    );
}

/// The minimum out of a bridge is counted in the output token on the
/// destination network, never in the input token's units.
#[test]
fn a_bridge_minimum_is_shown_in_the_output_tokens_units_on_the_destination() {
    struct TwoChains;
    impl Lookup for TwoChains {
        fn amount(&self, chain: &str, token: &str, raw: &str) -> Option<String> {
            match chain {
                "base" if token == USDC => {
                    Some(format!("{} USDC", raw.parse::<u64>().ok()? / 1_000_000))
                }
                "bsc" if token == "0x00000000000000000000000000000000000000dd" => Some(format!(
                    "{} USDC",
                    raw.parse::<u128>().ok()? / 1_000_000_000_000_000_000
                )),
                _ => None,
            }
        }
        fn symbol(&self, _chain: &str, _token: &str) -> Option<String> {
            None
        }
        fn action(&self, _machine: &str, _name: &str) -> Option<(String, String)> {
            None
        }
    }
    let p = call(
        json!({"kind":"bridge","order":{"bridge_id":1,"dest_chain":"bsc","recipient":null,
        "input_token":USDC,"output_token":"0x00000000000000000000000000000000000000dd",
        "input_amount":"5000000","min_output_amount":"4000000000000000000"}}),
    );
    let lines = review_terms(&p, "base", &TwoChains).unwrap();
    assert!(
        lines.contains(&"input amount: 5 USDC".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"min output amount: 4 USDC".to_string()),
        "{lines:?}"
    );
    // Unknown on the destination: raw, and said so.
    let q = call(
        json!({"kind":"bridge","order":{"bridge_id":1,"dest_chain":"arbitrum",
        "input_token":USDC,"output_token":"0x00000000000000000000000000000000000000ee",
        "input_amount":"5000000","min_output_amount":"4"}}),
    );
    let lines = review_terms(&q, "base", &TwoChains).unwrap();
    assert!(
        lines.contains(&"min output amount: 4 (raw value)".to_string()),
        "{lines:?}"
    );
}

/// The owner-approved line for a move between Hyperliquid venues (HIP-3), on the approval card.
struct Venues;
impl Lookup for Venues {
    fn amount(&self, _chain: &str, _token: &str, _raw: &str) -> Option<String> {
        None
    }
    fn symbol(&self, _chain: &str, _token: &str) -> Option<String> {
        None
    }
    fn action(&self, _machine: &str, _name: &str) -> Option<(String, String)> {
        None
    }
    fn dex_move(&self, _machine: &str, name: &str) -> Option<(String, bool)> {
        match name {
            "hyperliquid.move_usdc_to_dex.xyz" => Some(("xyz".into(), true)),
            "hyperliquid.move_usdc_from_dex.xyz" => Some(("xyz".into(), false)),
            _ => None,
        }
    }
}

#[test]
fn a_venue_move_reads_in_the_approved_words_with_its_8_decimal_amount() {
    let to = call(
        json!({"kind":"harvest","action":"hyperliquid.move_usdc_to_dex.xyz",
        "params":{"amount":"500000000"}}),
    );
    let lines = review_terms(&to, "hyperevm", &Venues).unwrap();
    assert!(
        lines.contains(&"Move 5 USDC in your Hyperliquid account to the xyz markets".to_string()),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("500000000")), "{lines:?}");
    let from = call(
        json!({"kind":"harvest","action":"hyperliquid.move_usdc_from_dex.xyz",
        "params":{"amount":"12345678"}}),
    );
    let lines = review_terms(&from, "hyperevm", &Venues).unwrap();
    assert!(
        lines.contains(
            &"Move 0.12345678 USDC in your Hyperliquid account from the xyz markets".to_string()
        ),
        "{lines:?}"
    );
    // Any other field: the call is shown field by field as before, never hidden behind the line.
    let extra = call(
        json!({"kind":"harvest","action":"hyperliquid.move_usdc_to_dex.xyz",
        "params":{"amount":"500000000","other":"1"}}),
    );
    let lines = review_terms(&extra, "hyperevm", &Venues).unwrap();
    assert!(!lines.iter().any(|l| l.starts_with("Move ")), "{lines:?}");
}

#[test]
fn sign_return_is_sent_only_when_known() {
    let mut item = crate::owner::needs_sources::stuck("base-safe", "base", 1);
    let plain = serde_json::to_value(&item).unwrap();
    assert!(plain.get("sign_return").is_none());
    item.sign_return = Some(SignReturn {
        state: SignReturnState::Received,
        at_unix: 42,
    });
    let v = serde_json::to_value(&item).unwrap();
    assert_eq!(
        v["sign_return"],
        serde_json::json!({"state": "received", "at_unix": 42})
    );
}

#[tokio::test]
async fn a_proposal_shows_its_page_return_from_the_store() {
    use crate::relay::client::Client;
    use crate::relay::fake::FakeRelay;
    use crate::relay::returns::{Setup, attach};
    let dir = tempfile::tempdir().unwrap();
    let base = crate::owner::needs_sources::stuck("base-safe", "base", 1);
    let item = with_sign_return(base.clone(), "p1", dir.path());
    assert!(item.sign_return.is_none(), "no return asked: nothing shown");

    let fake = FakeRelay::new(1_800_000_000);
    let setup = Setup::new(
        Client::new(fake.clone(), "https://relay.test", "https://curator.test").unwrap(),
        "dlk_test_only",
    );
    let link = "https://orbit.test/sign#v=1&kind=message&text=VGhpcyBpcyBhIHRlc3QgbWVzc2FnZSwgbG9uZ2VyIHRoYW4gMzIgYnl0ZXM";
    let full = attach(
        Some(&setup),
        dir.path(),
        "proposal:p1/s1",
        link,
        fake.now() + 3600,
        fake.now(),
    )
    .await;
    assert_ne!(full, link);
    let item = with_sign_return(base.clone(), "p1", dir.path());
    assert_eq!(
        item.sign_return.map(|r| r.state),
        Some(SignReturnState::Sent)
    );
    // Another proposal's return is not this one's.
    assert!(
        with_sign_return(base, "p10", dir.path())
            .sign_return
            .is_none()
    );
}

/// A perp order with a stop-loss: the title says market or limit, and the review shows the stop.
struct Perp;
impl Lookup for Perp {
    fn amount(&self, _c: &str, _t: &str, _r: &str) -> Option<String> {
        None
    }
    fn symbol(&self, _c: &str, _t: &str) -> Option<String> {
        None
    }
    fn action(&self, _m: &str, name: &str) -> Option<(String, String)> {
        (name == "hl.place_limit_order.BTC").then(|| ("place_limit_order".into(), "BTC".into()))
    }
    fn perp_stop(&self, _m: &str, _call: &str) -> Option<String> {
        Some("Stop-loss: once this order fills, Orbit places a stop-loss at $79,450.".into())
    }
}

fn perp(tif: &str, is_buy: bool) -> PendingConfirmation {
    let spec = json!({"kind":"harvest","action":"hl.place_limit_order.BTC",
        "params":{"is_buy":is_buy,"limit_px":"81000000000","sz":"10","reduce_only":false,"tif":tif,"slot":"0"}});
    let mut p = call(spec.clone());
    p.summary_json = json!({"kind":"harvest","action":"hl.place_limit_order.BTC"}).to_string();
    p
}

#[test]
fn a_market_order_is_never_titled_a_limit_order_and_its_stop_is_shown() {
    let market = review_item(&perp("3", true), "hyperevm", &Perp);
    assert_eq!(market.title, "Buy BTC · market order");
    let limit = review_item(&perp("2", false), "hyperevm", &Perp);
    assert_eq!(limit.title, "Sell BTC · limit order");
    let lines = review_terms(&perp("3", true), "hyperevm", &Perp).unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Stop-loss: once this order fills")),
        "{lines:?}"
    );
    // Without a stop, no stop line.
    let lines = review_terms(&perp("3", true), "hyperevm", &Fixed).unwrap();
    assert!(
        !lines.iter().any(|l| l.starts_with("Stop-loss")),
        "{lines:?}"
    );
}

/// The line saved with a send after its review: amounts in units, and what isn't known said so.
#[cfg(feature = "write")]
#[test]
fn a_reviews_words_carry_its_amounts() {
    let words = |spec: Value| {
        let mut c = review("pc_w", spec.clone(), "", "confirm", "mainnet", 100);
        c.call_spec_json = spec.to_string();
        review_words(&c, "base", &Fixed)
    };
    assert_eq!(words(swap()), "Swap 300 USDC for NVDAc");
    let order = words(
        json!({"kind": "harvest", "action": "hyperliquid.place_limit_order.BTC",
        "params": {"is_buy": true, "sz": "10000000", "limit_px": "300000000000", "tif": "3"}}),
    );
    for part in ["size 0.1", "price limit 3000"] {
        assert!(order.contains(part), "{part}: {order}");
    }
    let bridge = words(json!({"kind": "bridge", "order": {"input_token": USDC,
        "input_amount": "5000000", "recipient": "0xaa", "dest_chain": "mainnet"}}));
    assert_eq!(
        bridge,
        "Move money to another network, 5 USDC, to 0xaa on mainnet"
    );
    let deposit = words(
        json!({"kind": "manage_position", "mgmt_action": "morpho.deposit.usdc",
        "mgmt_params": {"amount": "7", "min_shares": "1"}}),
    );
    assert!(deposit.contains(", 7 (raw value"), "{deposit}");
    assert!(!deposit.contains("shares"), "{deposit}");
    // A minimum next to the amount is not a second amount being moved.
    let withdraw = words(
        json!({"kind": "manage_position", "mgmt_action": "morpho.deposit.usdc",
        "mgmt_params": {"amount": "7", "min_amount_out": "6"}}),
    );
    assert!(withdraw.contains(", 7 (raw value"), "{withdraw}");
    assert!(
        withdraw.contains("min amount out: 6 (raw value"),
        "{withdraw}"
    );
    assert!(!withdraw.contains(", 6 "), "{withdraw}");
}
