//! Relay as it answers now: five prices in 60 s, then "too many requests".
use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::chain::ProvidersExt as _;
use crate::gas_route::relay::BUSY;
use crate::gas_route::tests::{DEPOSIT, Fixture, fixture};
use crate::gas_route::{PlanError, Role, prepare, price_for_plan, send};
use crate::packages::gas_routes::RelayChain;
use crate::tools::gas_route_tools::GasRoute;
use crate::tools::operator_funding::{later_chains_gas, route_offer};

/// Relay's limit without a key, as measured: five answers in any 60 s, all networks together.
#[derive(Default)]
struct Limit(Vec<Instant>);

impl Limit {
    fn answers(&mut self, at: Instant) -> bool {
        self.0
            .retain(|t| at.saturating_duration_since(*t) < Duration::from_secs(60));
        let free = self.0.len() < 5;
        if free {
            self.0.push(at);
        }
        free
    }
}

/// The page asks for a refused plan again after this long, and offers sending the gas yourself
/// after the second refusal in a row.
const PAGE_ASKS_AGAIN: u64 = 45;
const FOUR: [&str; 4] = ["hyperevm", "mainnet", "optimism", "robinhood"];
const TWO: [&str; 2] = ["hyperevm", "mainnet"];
const BOUND: Duration = Duration::from_secs(25);

#[derive(Default)]
pub(crate) struct Relay {
    api_base: String,
    /// Five answers in a sliding minute; `None` answers everything.
    limit: Option<Limit>,
    /// The wait it names in a refusal.
    retry_after: Option<&'static str>,
    value: U256,
    /// It asks as much as it delivers, instead of `value`.
    value_is_amount: bool,
    answered: usize,
    refused: usize,
    /// The later networks' gas price, and the tip paid there on top (0: no fee history).
    price: u128,
    tip: u128,
    /// What every wallet holds on the later networks.
    balance: U256,
}

pub(crate) type Shared = Arc<Mutex<Relay>>;

fn quote(req: &Value, value: U256) -> Value {
    let user: Address = req["user"].as_str().unwrap().parse().unwrap();
    let order = alloy::primitives::B256::repeat_byte(0x66);
    let mut data = vec![0x49, 0x29, 0x0c, 0x1c];
    data.extend_from_slice(alloy::primitives::B256::left_padding_from(user.as_slice()).as_slice());
    data.extend_from_slice(order.as_slice());
    let value = value.to_string();
    let native = |chain: &Value| json!({ "chainId": chain, "address": Address::ZERO });
    json!({
        "steps": [{ "kind": "transaction", "requestId": order,
            "items": [{ "data": { "from": user, "to": DEPOSIT, "chainId": 8453,
                "value": value, "data": alloy::primitives::Bytes::from(data) } }] }],
        "details": { "recipient": req["recipient"],
            "currencyIn": { "amount": value, "currency": native(&json!(8453)) },
            "currencyOut": { "amount": req["amount"],
                "currency": native(&req["destinationChainId"]) } },
        "protocol": { "v2": { "orderId": order, "paymentDetails":
            { "depository": DEPOSIT, "currency": Address::ZERO, "amount": value } } }
    })
}

/// The gas-route fixture (Base and HyperEVM) with three more networks behind one stand-in, and a
/// Relay that keeps `limit`.
pub(crate) async fn setup(limit: bool) -> (Fixture, Shared) {
    use axum::response::IntoResponse as _;
    use axum::{Json, extract::Path, extract::State, http::StatusCode, routing::post};
    let relay: Shared = Arc::new(Mutex::new(Relay {
        limit: limit.then(Default::default),
        value: U256::from(10u128.pow(15)),
        price: 100_000_000,
        ..Default::default()
    }));
    let app = axum::Router::new()
        .route(
            "/limited/quote",
            post(
                |State(s): State<Shared>, Json(req): Json<Value>| async move {
                    let mut s = s.lock().unwrap();
                    let at = now(&s.api_base);
                    if s.limit.as_mut().is_none_or(|l| l.answers(at)) {
                        s.answered += 1;
                        let value = if s.value_is_amount {
                            req["amount"].as_str().unwrap().parse().unwrap()
                        } else {
                            s.value
                        };
                        return Json(quote(&req, value)).into_response();
                    }
                    s.refused += 1;
                    let mut refused = StatusCode::TOO_MANY_REQUESTS.into_response();
                    if let Some(wait) = s.retry_after {
                        refused
                            .headers_mut()
                            .insert("retry-after", wait.parse().unwrap());
                    }
                    refused
                },
            ),
        )
        .route(
            "/limited/intents/status/v2",
            axum::routing::get(|| async { Json(json!({ "status": "waiting" })) }),
        )
        .route(
            "/rpc/{id}",
            post(
                |State(s): State<Shared>, Path(id): Path<u64>, Json(req): Json<Value>| async move {
                    let result = match req["method"].as_str().unwrap() {
                        "eth_chainId" => format!("{id:#x}"),
                        "eth_gasPrice" => format!("{:#x}", s.lock().unwrap().price),
                        "eth_getBalance" => format!("{:#x}", s.lock().unwrap().balance),
                        "eth_feeHistory" if s.lock().unwrap().tip > 0 => {
                            let (base, tip) = {
                                let s = s.lock().unwrap();
                                (format!("{:#x}", s.price), format!("{:#x}", s.tip))
                            };
                            return Json(json!({ "jsonrpc": "2.0", "id": req["id"], "result": {
                                "oldestBlock": "0x1", "baseFeePerGas": [base, base],
                                "gasUsedRatio": [0.5], "reward": [[tip]] } }));
                        }
                        // A setup estimate asks for more; it is left without an answer.
                        _ => {
                            return Json(json!({ "jsonrpc": "2.0", "id": req["id"],
                                "error": { "code": -32601, "message": "not served" } }));
                        }
                    };
                    Json(json!({ "jsonrpc": "2.0", "id": req["id"], "result": result }))
                },
            ),
        )
        .with_state(relay.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut f = fixture().await;
    for name in FOUR.iter().filter(|n| **n != "hyperevm") {
        let id = crate::chain::chain_id_for(name).unwrap();
        f.ctx.settings.rpc_urls.insert(
            (*name).into(),
            crate::settings::Endpoints::One(format!("{url}/rpc/{id}")),
        );
        f.routes.chains.insert(
            id.to_string(),
            RelayChain {
                contracts: vec![Address::repeat_byte(0x71)],
            },
        );
    }
    f.ctx.providers = crate::chain::Providers::from_settings(&f.ctx.settings)
        .await
        .unwrap();
    f.routes.api_base = format!("{url}/limited");
    relay.lock().unwrap().api_base = f.routes.api_base.clone();
    (f, relay)
}

pub(crate) fn set_value(relay: &Shared, value: U256) {
    relay.lock().unwrap().value = value;
}

/// The wallets on the later networks were filled by hand.
pub(crate) fn fill(relay: &Shared, balance: U256) {
    relay.lock().unwrap().balance = balance;
}

/// Forget the pause and the prices of this stand-in.
fn forget(f: &Fixture) {
    held(&PAUSED_UNTIL).remove(&f.routes.api_base);
    held(&KEPT).retain(|k, _| k.0 != f.routes.api_base);
}

/// The offer to move gas to `to`, as every status read there works it out.
async fn offer(f: &Fixture, to: &str) -> Value {
    offer_for(f, to, 10u128.pow(16), None).await
}

async fn offer_for(f: &Fixture, to: &str, need: u128, ceiling: Option<u128>) -> Value {
    let route = GasRoute::Catalog(f.routes.clone());
    let (me, need) = (f.ctx.operator.unwrap(), Some(U256::from(need)));
    let ceiling = ceiling.map(U256::from);
    route_offer(&f.ctx, &route, to, me, None, need, ceiling).await
}

/// What two later networks' setups needed in a real first setup, in wei: the figure counts it at
/// twice today's gas price, the offer at today's.
const FIGURE_NEEDS: [(&str, u128); 2] = [
    ("hyperevm", 14_508_807_345_015_850),
    ("mainnet", 15_569_298_944_692_200),
];
const OFFER_NEEDS: [(&str, u128); 2] = [
    ("hyperevm", 7_563_732_912_865_850),
    ("mainnet", 8_116_588_500_892_200),
];

/// The figure's row with those needs.
async fn figure_for_setup(f: &Fixture) -> Option<U256> {
    let needs = FIGURE_NEEDS.map(|(c, n)| (c.to_owned(), Ok(U256::from(n))));
    later_chains_gas(
        Some(&f.routes),
        TWO.map(str::to_owned).to_vec(),
        &f.ctx.providers,
        f.ctx.operator.unwrap(),
        &needs.into(),
        BOUND,
    )
    .await
    .expect("a row")
    .amount
}

/// The Base wallet holds `more` above its own reserve and one action's gas.
fn base_spares(f: &Fixture, more: u128) {
    use crate::setup::{ACTION_GAS_UNITS, GasRole, gas_floor_wei};
    let price = crate::gas_route::tests::BASE_PRICE;
    f.set_base_payer_balance(
        gas_floor_wei(GasRole::Operator, price) + U256::from(ACTION_GAS_UNITS * price * 2 + more),
    );
}

/// Move this stand-in's clock on.
pub(crate) fn pass(f: &Fixture, seconds: u64) {
    *held(&MOVED).entry(f.routes.api_base.clone()).or_default() += Duration::from_secs(seconds);
}

fn answered(relay: &Shared) -> usize {
    relay.lock().unwrap().answered
}

pub(crate) fn asked(relay: &Shared) -> usize {
    let r = relay.lock().unwrap();
    r.answered + r.refused
}

/// The figure's row for `networks`, as every status read works it out.
async fn figure(f: &Fixture, operator: Address, networks: &[&str]) -> Option<U256> {
    later_chains_gas(
        Some(&f.routes),
        networks.iter().map(|n| (*n).to_owned()).collect(),
        &f.ctx.providers,
        operator,
        &Default::default(),
        BOUND,
    )
    .await
    .expect("a row")
    .amount
}

/// The spending plan's prices: one network after the other, ending at the first refusal.
pub(crate) async fn plan(f: &Fixture, networks: &[&str]) -> Result<(), PlanError> {
    for to in networks {
        price_for_plan(&f.ctx, &f.routes, "base", to, None, None, None).await?;
    }
    Ok(())
}

fn busy() -> Result<(), PlanError> {
    Err(PlanError::Transient(BUSY.into()))
}

/// Base and two more networks. The page reads the figure every 5 s for a minute while gas prices
/// move, then the plan is made: four requests in all, and none refused.
#[tokio::test]
async fn a_first_setup_with_three_networks_gets_its_plan() {
    let (f, relay) = setup(true).await;
    let me = f.ctx.operator.unwrap();
    for step in 0..11u128 {
        relay.lock().unwrap().price = 100_000_000 + step * 900_000;
        assert!(figure(&f, me, &TWO).await.is_some(), "read {step}");
        pass(&f, 5);
    }
    assert_eq!(asked(&relay), 2, "the figure: one per later network");
    assert_eq!(plan(&f, &TWO).await, Ok(()));
    assert_eq!(asked(&relay), 4, "the plan: one per later network");
}

/// The offers for both later networks, as a status read there works them out.
async fn offers_for_setup(f: &Fixture, available: bool) {
    for (n, (to, need)) in OFFER_NEEDS.into_iter().enumerate() {
        let offer = offer_for(f, to, need, Some(FIGURE_NEEDS[n].1)).await;
        assert_eq!(offer["available"], available, "{to}: {offer}");
        if !available {
            assert_eq!(offer["reason"], "no_spare_source_gas", "{to}: {offer}");
        }
    }
}

/// The same with what the figure and the offers really need, which differ by about half: figure,
/// both offers, figure again, then the plan, within a minute. It fits whichever is read first and
/// whether the agent's wallet on Base is still empty or already funded.
#[tokio::test]
async fn the_figure_and_the_offers_leave_the_first_plan_its_answers() {
    for (funded, offers_first) in [(false, false), (true, false), (false, true), (true, true)] {
        let why = format!("funded: {funded}, offers first: {offers_first}");
        let (f, relay) = setup(true).await;
        if !funded {
            f.set_base_payer_balance(U256::ZERO);
        }
        if offers_first {
            offers_for_setup(&f, funded).await;
            pass(&f, 2);
        }
        assert!(figure_for_setup(&f).await.is_some(), "{why}");
        pass(&f, 2);
        offers_for_setup(&f, funded).await;
        pass(&f, 5);
        assert!(figure_for_setup(&f).await.is_some(), "{why}");
        assert_eq!(asked(&relay), 2, "one per later network; {why}");
        pass(&f, 24);
        assert_eq!(plan(&f, &TWO).await, Ok(()), "{why}");
        assert_eq!(asked(&relay), 4, "the plan: one per later network; {why}");
    }
}

/// The wallet can pay for what the offer needs, but not for the larger amount the figure counts:
/// the offer prices its own amount and says yes, whoever was first. When it can't pay that either,
/// it says no. The figure keeps its own price all along.
#[tokio::test]
async fn an_offer_asks_for_its_own_amount_when_the_larger_does_not_fit() {
    let ((to, need), (_, ceiling)) = (OFFER_NEEDS[1], FIGURE_NEEDS[1]);
    for (spare, asks, fits) in [
        (ceiling * 2, 0, true),
        (need + need / 2, 1, true),
        (need / 4, 1, false),
    ] {
        for offer_first in [false, true] {
            let why = format!("{spare}, offer first: {offer_first}");
            let (f, relay) = setup(false).await;
            relay.lock().unwrap().value_is_amount = true;
            base_spares(&f, spare);
            if !offer_first {
                assert!(figure_for_setup(&f).await.is_some(), "{why}");
            }
            for _ in 0..2 {
                let offer = offer_for(&f, to, need, Some(ceiling)).await;
                assert_eq!(offer["available"], fits, "{why}: {offer}");
                if !fits {
                    assert_eq!(offer["reason"], "no_spare_source_gas", "{why}: {offer}");
                }
            }
            assert!(figure_for_setup(&f).await.is_some(), "{why}");
            assert_eq!(asked(&relay), 2 + asks, "{why}");
        }
    }
}

/// Base and four more networks don't fit into one minute (four for the figure, four for the plan).
/// The page's second try, 45 s later, gets the plan when the figure was priced at least 15 s
/// before the first, although the page keeps reading the figure.
#[tokio::test]
async fn with_five_networks_the_pages_second_try_gets_the_plan() {
    let (f, relay) = setup(true).await;
    let me = f.ctx.operator.unwrap();
    assert!(figure(&f, me, &FOUR).await.is_some());
    assert_eq!(answered(&relay), 4);
    pass(&f, 15);
    assert_eq!(plan(&f, &FOUR).await, busy());
    for _ in 0..PAGE_ASKS_AGAIN / 5 {
        pass(&f, 5);
        figure(&f, me, &FOUR).await;
    }
    assert_eq!(plan(&f, &FOUR).await, Ok(()));
}

/// Made sooner after the figure, the plan is refused at the second try too: the figure's requests
/// still count. It works a minute after the first try, as the answer says.
#[tokio::test]
async fn with_five_networks_a_plan_right_after_the_figure_needs_the_whole_minute() {
    let (f, relay) = setup(true).await;
    let me = f.ctx.operator.unwrap();
    assert!(figure(&f, me, &FOUR).await.is_some());
    assert_eq!(plan(&f, &FOUR).await, busy());
    pass(&f, 60);
    // Read before the second try: it asks for nothing.
    let before = asked(&relay);
    assert_eq!(figure(&f, me, &FOUR).await, None);
    assert_eq!(asked(&relay), before);
    assert_eq!(plan(&f, &FOUR).await, Ok(()));
}

/// Adding one network: the page reads the offer every 5 s, then the plan is made and carried out,
/// all in one minute. The figure on Base shares the offer's price.
#[tokio::test]
async fn adding_a_network_fits_into_one_minute() {
    let (f, relay) = setup(true).await;
    for read in 0..10 {
        let offer = offer(&f, "hyperevm").await;
        assert_eq!(offer["available"], true, "read {read}: {offer}");
        pass(&f, 5);
    }
    assert_eq!(asked(&relay), 1, "the offer");
    assert_eq!(plan(&f, &["hyperevm"]).await, Ok(()));
    let made = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let id = serde_json::from_value(made["plan_id"].clone()).unwrap();
    send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap();
    assert_eq!(asked(&relay), 4, "and one each: plan, prepare, send");
    assert_eq!(f.base_send_count(), 1);
}

/// Two reads at the same time ask once.
#[tokio::test]
async fn reads_at_the_same_time_share_one_request() {
    let (f, relay) = setup(true).await;
    let me = f.ctx.operator.unwrap();
    let (a, b) = tokio::join!(figure(&f, me, &TWO), figure(&f, me, &TWO));
    assert!(a.is_some() && a == b);
    assert_eq!(asked(&relay), 2, "one per network");
}

/// A kept price is shown only where it still fits: the same wallet and route, not older than a
/// minute, and an amount that covers what is needed now without being far above it.
#[tokio::test]
async fn a_kept_price_is_reused_only_where_it_fits() {
    let (f, relay) = setup(false).await;
    let me = f.ctx.operator.unwrap();
    let one = ["mainnet"];
    let set_price = |p: u128| relay.lock().unwrap().price = p;
    let mut expected = 1;
    for (price, wait, asks, why) in [
        (100_000_000, 0, false, "the same"),
        (109_000_000, 0, false, "a little more is needed: covered"),
        (120_000_000, 0, true, "more than it covers"),
        (60_000_000, 0, true, "far less is needed"),
        (60_000_000, 40, false, "not yet a minute old"),
        (60_000_000, 20, true, "a minute old"),
    ] {
        if expected == 1 && price == 100_000_000 {
            assert!(figure(&f, me, &one).await.is_some());
        }
        set_price(price);
        pass(&f, wait);
        assert!(figure(&f, me, &one).await.is_some(), "{why}");
        expected += usize::from(asks);
        assert_eq!(asked(&relay), expected, "{why}");
    }
    let other = Address::repeat_byte(0x42);
    assert!(figure(&f, other, &one).await.is_some());
    assert_eq!(asked(&relay), expected + 1, "another wallet");
}

/// After "too many requests" neither the figure nor the offer asks until the wait is over, and the
/// figure is unpriced, never invented. A plan still asks.
#[tokio::test]
async fn after_a_refusal_only_a_plan_asks() {
    for (named, wait) in [(None, 60), (Some("7"), 7)] {
        let (f, relay) = setup(true).await;
        let me = f.ctx.operator.unwrap();
        relay.lock().unwrap().retry_after = named;
        let at = now(&f.routes.api_base);
        relay.lock().unwrap().limit = Some(Limit(vec![at; 5]));
        assert_eq!(figure(&f, me, &["mainnet"]).await, None);
        assert_eq!(asked(&relay), 1);

        // The wait and the 30 s left to a plan.
        pass(&f, wait + 20);
        assert_eq!(figure(&f, me, &["mainnet"]).await, None);
        assert_eq!(
            offer(&f, "hyperevm").await["reason"],
            "route_price_pending",
            "not a \"no\""
        );
        assert_eq!(asked(&relay), 1, "neither asked");
        let _ = plan(&f, &["mainnet"]).await;
        assert_eq!(asked(&relay), 2, "the plan asked");

        relay.lock().unwrap().limit = None;
        forget(&f);
        assert!(figure(&f, me, &["mainnet"]).await.is_some());
    }
}

/// A plan and its send ask Relay themselves although the figure has a price for the same route,
/// and the send refuses on the price it got.
#[tokio::test]
async fn a_plan_and_a_send_never_use_a_kept_price() {
    let (f, relay) = setup(false).await;
    let me = f.ctx.operator.unwrap();
    assert!(figure(&f, me, &["hyperevm"]).await.is_some());
    assert_eq!(asked(&relay), 1);

    let plan = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    assert_eq!(asked(&relay), 2, "the plan asked");
    let id = serde_json::from_value(plan["plan_id"].clone()).unwrap();

    relay.lock().unwrap().value = U256::from(3 * 10u128.pow(15));
    let refused = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
        .await
        .unwrap_err();
    assert_eq!(asked(&relay), 3, "the send asked");
    assert!(refused.contains("price went up"), "{refused}");
    assert_eq!(f.base_send_count(), 0);
}

/// A send Relay refuses for now sends nothing, says so, and works a minute later.
#[tokio::test]
async fn a_send_refused_for_now_works_a_minute_later() {
    let (f, relay) = setup(true).await;
    let plan = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None)
        .await
        .unwrap();
    let id = serde_json::from_value(plan["plan_id"].clone()).unwrap();
    let at = now(&f.routes.api_base);
    relay.lock().unwrap().limit = Some(Limit(vec![at; 5]));
    let go = || send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true);
    assert_eq!(go().await.unwrap_err(), BUSY);
    assert_eq!(crate::gas_route::was_signed(&f.ctx, id), Ok(false));
    assert_eq!(f.base_send_count(), 0);
    pass(&f, 60);
    go().await.unwrap();
    assert_eq!(f.base_send_count(), 1);
}

/// What the owner reads when a plan is refused for now.
#[test]
fn a_plan_refused_for_now_says_when_to_try_again() {
    let r = crate::tools::funding_plan_tools::route_refused(
        "HyperEVM",
        PlanError::Transient(BUSY.into()),
    );
    assert_eq!(
        r.message,
        "Orbit couldn't get a price for the gas on HyperEVM right now. Nothing was sent. Try again \
         in a minute."
    );
    assert_eq!(
        (r.code, r.retry),
        (Some("gas_price_unavailable"), Some(true))
    );
}

/// What a network pays in tips counts in what is delivered there, like its base fee.
#[tokio::test]
async fn the_tip_counts_in_what_is_delivered() {
    let (f, relay) = setup(false).await;
    let delivered = || async {
        let (v, _) = price_for_plan(&f.ctx, &f.routes, "base", "optimism", None, None, None)
            .await
            .unwrap();
        v["amount_out_raw"]
            .as_str()
            .unwrap()
            .parse::<U256>()
            .unwrap()
    };
    let floor = |price| crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, price);
    assert_eq!(delivered().await, floor(100_000_000));
    relay.lock().unwrap().tip = 2_000_000_000;
    assert_eq!(delivered().await, floor(2_100_000_000));
}

/// The tip jumps by half and falls again while the page reads the figure. The plan comes, or is
/// refused with the known sentence and comes a minute later.
#[tokio::test]
async fn a_tip_that_jumps_while_the_figure_is_read_still_leaves_a_plan() {
    let (f, relay) = setup(true).await;
    let me = f.ctx.operator.unwrap();
    for step in 0..11 {
        relay.lock().unwrap().tip = if (4..7).contains(&step) {
            50_000_000
        } else {
            0
        };
        figure(&f, me, &TWO).await;
        pass(&f, 5);
    }
    let figure_asked = asked(&relay);
    let first = plan(&f, &TWO).await;
    println!(
        "figure asked {figure_asked}, plan {first:?}, asked {}",
        asked(&relay)
    );
    assert!(first == Ok(()) || first == busy(), "{first:?}");
    pass(&f, 60);
    assert_eq!(plan(&f, &TWO).await, Ok(()));
}
