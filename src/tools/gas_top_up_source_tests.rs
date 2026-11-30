//! Gas Top Up pays from the Safe's wrapped native token; a Safe that holds too
//! little of it is told so plainly.
use super::{gas_top_up_agent_next, gas_top_up_source_note};
use alloy::primitives::U256;

#[test]
fn a_safe_with_no_wrapped_native_is_told_plainly() {
    let note =
        gas_top_up_source_note("ETH", U256::from(5u64), Some(U256::ZERO), &[]).expect("note");
    assert!(note.contains("wrapped ETH (WETH)"), "{note}");
    assert!(note.contains("holds none right now"), "{note}");
    assert!(note.contains("can't refill"), "{note}");
    assert!(note.contains("until some WETH is added"), "{note}");
    for technical in ["base unit", "wei", "0x", "unwrap", "permission"] {
        assert!(!note.contains(technical), "{technical}: {note}");
    }
}

#[test]
fn too_little_for_one_top_up_is_said_too() {
    let note = gas_top_up_source_note("HYPE", U256::from(5u64), Some(U256::from(4u64)), &[])
        .expect("note");
    assert!(note.contains("WHYPE"), "{note}");
    assert!(note.contains("less than one top-up"), "{note}");
}

/// A Safe that holds something swappable is not a user step. The note is plain;
/// the agent field names the tools; no amount is invented.
#[test]
fn a_safe_holding_a_swappable_asset_names_the_agents_own_fix() {
    for held in [U256::ZERO, U256::from(4u64)] {
        let swap = [Some("AERO".to_string())];
        let note =
            gas_top_up_source_note("ETH", U256::from(5u64), Some(held), &swap).expect("note");
        assert!(
            note.contains("Your agent can refill its own gas by swapping a little of your Safe's AERO into WETH. Nothing for you to do."),
            "{note}"
        );
        assert!(!note.contains("is added to the Safe"), "{note}");
        assert!(!note.contains("can't refill"), "{note}");
        for technical in [
            "base unit",
            "wei",
            "0x",
            "unwrap",
            "permission",
            "_",
            "get_swap_quote",
            "simulate",
            "execute",
        ] {
            assert!(!note.contains(technical), "{technical}: {note}");
        }
        assert!(!note.chars().any(|c| c.is_ascii_digit()), "{note}");
        let next = gas_top_up_agent_next("ETH", U256::from(5u64), Some(held), &swap).expect("next");
        assert!(
            next.starts_with("No owner step is needed: swap AERO into WETH"),
            "{next}"
        );
        assert!(
            next.contains("only this row's shortfall_base_units"),
            "{next}"
        );
        assert!(
            next.contains("get_swap_quote, then simulate_action, then execute_action when get_swap_quote says executable: true"),
            "{next}"
        );
        assert!(!next.chars().any(|c| c.is_ascii_digit()), "{next}");
    }
}

#[test]
fn nothing_swappable_tells_the_agent_to_relay_add_some() {
    let next = gas_top_up_agent_next("ETH", U256::from(5u64), Some(U256::ZERO), &[]).unwrap();
    assert!(next.contains("Relay source_note"), "{next}");
    assert!(!next.contains("No owner step"), "{next}");
}

#[test]
fn enough_or_unread_says_nothing() {
    for swap in [&[][..], &[Some("AERO".to_string())][..]] {
        for f in [gas_top_up_source_note, gas_top_up_agent_next] {
            assert!(f("ETH", U256::from(5u64), Some(U256::from(5u64)), swap).is_none());
            // An unread balance is not reported as empty.
            assert!(f("ETH", U256::from(5u64), None, swap).is_none());
        }
    }
}

#[test]
fn several_swappable_tokens_or_an_unshowable_symbol_say_your_safes_money() {
    for swap in [
        vec![Some("AERO".to_string()), Some("USDC".to_string())],
        vec![None],
    ] {
        let note =
            gas_top_up_source_note("ETH", U256::from(5u64), Some(U256::ZERO), &swap).expect("note");
        assert!(
            note.contains(
                "swapping a little of your Safe's money into WETH. Nothing for you to do."
            ),
            "{note}"
        );
        let next = gas_top_up_agent_next("ETH", U256::from(5u64), Some(U256::ZERO), &swap).unwrap();
        assert!(
            next.contains("swap one of the Safe's tokens into WETH"),
            "{next}"
        );
    }
}

mod swappable {
    use super::super::{
        HeldToken, gas_top_up_source_note, held_tokens, refill_rows, swappable_sources,
    };
    use alloy::primitives::{Address, U256, keccak256};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
        time::Duration,
    };

    const E18: u128 = 1_000_000_000_000_000_000;
    // 0.001 WETH missing, worth 3 at the module's prices (WETH at 3000).
    const SHORTFALL: u64 = 1_000_000_000_000_000;

    fn safe() -> Address {
        Address::repeat_byte(1)
    }
    fn module() -> Address {
        Address::repeat_byte(2)
    }
    fn weth() -> Address {
        Address::repeat_byte(0xee)
    }
    fn cfg(swappers: Value) -> crate::settings::MachineConfig {
        serde_json::from_value(
            json!({"chain":"base","safe":safe(),"module":module(),"swappers":swappers}),
        )
        .unwrap()
    }
    fn routed() -> crate::settings::MachineConfig {
        cfg(json!({"kyber":2}))
    }
    fn token(byte: u8, symbol: &str, decimals: u8) -> HeldToken {
        HeldToken {
            address: Address::repeat_byte(byte),
            symbol: Some(symbol.into()),
            decimals,
        }
    }

    /// A content-addressed chain: answers by contract and argument, so
    /// concurrent reads get the right answer in any order.
    #[derive(Default)]
    struct Chain {
        /// Registered feed routes and their reference prices.
        prices: BTreeMap<Address, U256>,
        /// The Safe's balance of each token.
        balances: BTreeMap<Address, U256>,
        delay: Duration,
        calls: usize,
        /// Requests held at once, and the most at any time.
        in_flight: usize,
        max_in_flight: usize,
    }
    struct Rpc {
        state: Arc<Mutex<Chain>>,
        provider: crate::chain::RootProvider,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Rpc {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    async fn answer(
        axum::extract::State(state): axum::extract::State<Arc<Mutex<Chain>>>,
        axum::Json(req): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let delay = {
            let mut s = state.lock().unwrap();
            s.calls += 1;
            s.in_flight += 1;
            s.max_in_flight = s.max_in_flight.max(s.in_flight);
            s.delay
        };
        tokio::time::sleep(delay).await;
        let mut s = state.lock().unwrap();
        s.in_flight -= 1;
        let word = |v: U256| json!(format!("0x{v:064x}"));
        let result = match req["method"].as_str().unwrap() {
            "eth_chainId" => json!("0x2105"),
            "eth_call" => {
                let call = &req["params"][0];
                let to: Address = call["to"].as_str().unwrap().parse().unwrap();
                let input = call.get("input").or_else(|| call.get("data")).unwrap();
                let bytes = alloy::primitives::hex::decode(input.as_str().unwrap()).unwrap();
                let arg = Address::from_slice(&bytes[16..36]);
                let selector = &bytes[..4];
                if selector == &keccak256("balanceOf(address)")[..4] {
                    assert_eq!(arg, safe());
                    word(s.balances.get(&to).copied().unwrap_or_default())
                } else if selector == &keccak256("isFeedRouteRegistered(address)")[..4] {
                    assert_eq!(to, module());
                    word(U256::from(s.prices.contains_key(&arg) as u8))
                } else if selector == &keccak256("getReferencePrice(address)")[..4] {
                    word(s.prices[&arg])
                } else {
                    panic!("unexpected call")
                }
            }
            other => panic!("unexpected RPC {other}"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }
    async fn rpc(chain: Chain) -> Rpc {
        let state = Arc::new(Mutex::new(chain));
        let app = axum::Router::new()
            .route("/", axum::routing::post(answer))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let provider = crate::chain::provider_from_endpoints(&[url], "test chain").unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Rpc {
            state,
            provider,
            server,
        }
    }
    /// WETH routed at 3000, plus `held` as (token, price, Safe balance).
    fn chain(held: &[(Address, Option<u128>, u128)]) -> Chain {
        let mut c = Chain::default();
        c.prices.insert(weth(), U256::from(3000 * E18));
        for (token, price, balance) in held {
            if let Some(p) = price {
                c.prices.insert(*token, U256::from(*p));
            }
            c.balances.insert(*token, U256::from(*balance));
        }
        c
    }
    async fn sources(
        rpc: &Rpc,
        cfg: &crate::settings::MachineConfig,
        held: &[HeldToken],
    ) -> Vec<Option<String>> {
        swappable_sources(
            &rpc.provider,
            cfg,
            weth(),
            U256::from(SHORTFALL),
            held,
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await
    }

    /// Several held tokens are read one after another, never at once, so a
    /// status call never bursts on a rate-limited plan.
    #[tokio::test(flavor = "multi_thread")]
    async fn held_tokens_are_read_one_at_a_time() {
        let held = [
            token(7, "AERO", 18),
            token(8, "USDS", 18),
            token(9, "DAI", 18),
            token(10, "CBBTC", 18),
        ];
        let mut c = chain(
            &held
                .iter()
                .map(|t| (t.address, Some(E18), 5 * E18))
                .collect::<Vec<_>>(),
        );
        c.delay = Duration::from_millis(20);
        let rpc = rpc(c).await;
        let found = sources(&rpc, &routed(), &held).await;
        assert_eq!(found.len(), held.len(), "{found:?}");
        let s = rpc.state.lock().unwrap();
        assert!(
            s.calls > held.len() * 2,
            "every token was read: {}",
            s.calls
        );
        assert_eq!(s.max_in_flight, 1, "requests in flight at once");
    }

    /// Four held tokens at about 150 ms per request take longer than the
    /// swappable bound. The check stops at its bound and keeps what it found, so
    /// the first token's "swap it yourself" stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn out_of_time_keeps_the_tokens_already_found() {
        let held = [
            token(6, "USDC", 18),
            token(7, "AERO", 18),
            token(8, "USDS", 18),
            token(9, "DAI", 18),
        ];
        let mut c = chain(
            &held
                .iter()
                .map(|t| (t.address, Some(E18), 5 * E18))
                .collect::<Vec<_>>(),
        );
        c.delay = Duration::from_millis(150);
        let rpc = rpc(c).await;
        // WETH's price (2 requests) and the first token (3) fit; not all 14.
        let until = tokio::time::Instant::now() + Duration::from_millis(1_000);
        let found = swappable_sources(
            &rpc.provider,
            &routed(),
            weth(),
            U256::from(SHORTFALL),
            &held,
            until,
        )
        .await;
        assert!(tokio::time::Instant::now() < until + Duration::from_millis(100));
        assert!(!found.is_empty(), "the first token is kept");
        assert_eq!(found[0], Some("USDC".to_string()));
        assert!(found.len() < held.len(), "{found:?}");
    }

    /// Any held token with a route qualifies, not only USDC.
    #[tokio::test]
    async fn a_safe_holding_only_a_non_usdc_swappable_token_gets_swap_it_yourself() {
        let aero = token(7, "AERO", 18);
        let rpc = rpc(chain(&[(aero.address, Some(E18), 5 * E18)])).await; // 3 needed, 5 held.
        let found = sources(&rpc, &routed(), &[aero]).await;
        assert_eq!(found, vec![Some("AERO".to_string())]);
        let note =
            gas_top_up_source_note("ETH", U256::from(SHORTFALL), Some(U256::ZERO), &found).unwrap();
        assert!(note.contains("AERO"), "{note}");
        assert!(!note.contains("is added to the Safe"), "{note}");
    }

    #[tokio::test]
    async fn a_safe_holding_only_unrouted_tokens_keeps_add_some() {
        let aero = token(7, "AERO", 18);
        let rpc = rpc(chain(&[(aero.address, None, 5 * E18)])).await;
        let found = sources(&rpc, &routed(), &[aero]).await;
        assert!(found.is_empty());
        let note =
            gas_top_up_source_note("ETH", U256::from(SHORTFALL), Some(U256::ZERO), &found).unwrap();
        assert!(
            note.contains("until some WETH is added to the Safe"),
            "{note}"
        );
    }

    #[tokio::test]
    async fn too_little_of_a_routed_token_for_the_shortfall_is_not_swappable() {
        let (aero, usds) = (token(7, "AERO", 18), token(8, "USDS", 18));
        let rpc = rpc(chain(&[
            (aero.address, Some(E18), 2 * E18), // 3 needed, 2 held.
            (usds.address, Some(E18), 3 * E18), // Exactly the shortfall's worth.
        ]))
        .await;
        assert_eq!(
            sources(&rpc, &routed(), &[aero, usds]).await,
            vec![Some("USDS".to_string())]
        );
    }

    /// A 6-decimal token (USDC-like) at 1: 0.001 WETH at 3000 is 3_000_000
    /// base units.
    #[tokio::test]
    async fn a_six_decimal_token_is_valued_in_its_own_units() {
        let usdc = token(6, "USDC", 6);
        for (held, swappable) in [(2_999_999u128, false), (3_000_000, true)] {
            let rpc = rpc(chain(&[(usdc.address, Some(E18), held)])).await;
            assert_eq!(
                !sources(&rpc, &routed(), std::slice::from_ref(&usdc))
                    .await
                    .is_empty(),
                swappable,
                "{held}"
            );
        }
    }

    #[tokio::test]
    async fn no_swap_route_or_unrouted_wrapped_native_reads_nothing_swappable() {
        let aero = token(7, "AERO", 18);
        // No swap route configured: no read at all.
        let rpc_ = rpc(chain(&[(aero.address, Some(E18), 5 * E18)])).await;
        assert!(
            sources(&rpc_, &cfg(json!({})), std::slice::from_ref(&aero))
                .await
                .is_empty()
        );
        assert_eq!(rpc_.state.lock().unwrap().calls, 0);
        // The wrapped native has no price route: nothing can be valued.
        let mut unrouted = chain(&[(aero.address, Some(E18), 5 * E18)]);
        unrouted.prices.remove(&weth());
        let rpc_ = rpc(unrouted).await;
        assert!(
            sources(&rpc_, &routed(), std::slice::from_ref(&aero))
                .await
                .is_empty()
        );
    }

    fn snapshot(tokens: &[(u8, &str)]) -> String {
        Value::from(
            tokens
                .iter()
                .map(|(b, sym)| {
                    json!({"address":Address::repeat_byte(*b).to_checksum(None),
                    "symbol":sym,"decimals":18,"raw":"1","amount":"0","registered_in":"both"})
                })
                .collect::<Vec<_>>(),
        )
        .to_string()
    }
    fn top_up_rows() -> Vec<Value> {
        [(3u8, "operator_top_up"), (4, "guardian_top_up")]
            .iter()
            .map(|(r, action)| {
                json!({"action":action,"recipient":Address::repeat_byte(*r).to_checksum(None),
                "wrapped_token":weth().to_checksum(None),"amount_base_units":SHORTFALL.to_string()})
            })
            .collect()
    }

    /// Two short rows share one swappable check and its result. Write build
    /// only: the read-only build never runs the check, so it makes only the two
    /// balance reads.
    #[cfg(feature = "write")]
    #[tokio::test]
    async fn two_short_rows_share_one_check() {
        let held: Vec<_> = (7..10)
            .map(|b| (Address::repeat_byte(b), Some(E18), 5 * E18))
            .collect();
        let rpc = rpc(chain(&held)).await;
        let snap = snapshot(&[(7, "AERO"), (8, "USDS"), (9, "DAI")]);
        let (wrapped, rows) = refill_rows(
            &rpc.provider,
            &routed(),
            "ETH",
            (Some(Address::repeat_byte(3)), Some(Address::repeat_byte(4))),
            &top_up_rows(),
            Some(&snap),
            tokio::time::Instant::now() + Duration::from_secs(5),
        )
        .await;
        assert_eq!(wrapped.len(), 2);
        // 2 WETH balances, then one check: WETH route and price, then per
        // token route, price and balance.
        assert_eq!(rpc.state.lock().unwrap().calls, 2 + 2 + 3 * 3);
        for row in &rows {
            let note = row["source_note"].as_str().unwrap();
            assert!(note.contains("your Safe's money"), "{note}");
            assert!(
                row["agent_next"]
                    .as_str()
                    .unwrap()
                    .contains("get_swap_quote")
            );
        }
    }

    /// With slow reads the gas reading still answers within its deadline, its
    /// balances intact; the unfinished check says "add some".
    #[tokio::test]
    async fn slow_reads_still_answer_the_gas_reading_within_the_deadline() {
        let held: Vec<_> = (7..13)
            .map(|b| (Address::repeat_byte(b), Some(E18), 5 * E18))
            .collect();
        let mut slow = chain(&held);
        slow.delay = Duration::from_millis(400);
        let rpc = rpc(slow).await;
        let snap = snapshot(&[
            (7, "A"),
            (8, "B"),
            (9, "C"),
            (10, "D"),
            (11, "E"),
            (12, "F"),
        ]);
        let budget = Duration::from_secs(2);
        let started = tokio::time::Instant::now();
        let (wrapped, rows) = tokio::time::timeout(
            budget,
            refill_rows(
                &rpc.provider,
                &routed(),
                "ETH",
                (Some(Address::repeat_byte(3)), Some(Address::repeat_byte(4))),
                &top_up_rows(),
                Some(&snap),
                started + budget,
            ),
        )
        .await
        .expect("answered within the deadline");
        assert!(started.elapsed() < budget);
        assert_eq!(rows.len(), 2);
        for (w, row) in wrapped.iter().zip(&rows) {
            assert_eq!(w["balance_base_units"], json!("0"));
            assert_eq!(row["shortfall_base_units"], json!(SHORTFALL.to_string()));
            let note = row["source_note"].as_str().unwrap();
            assert!(note.contains("is added to the Safe"), "{note}");
        }
    }

    #[test]
    fn held_tokens_are_the_trusted_nonzero_ones_with_decimals_but_not_wrapped() {
        let a = |b: u8| Address::repeat_byte(b).to_checksum(None);
        let rows = json!([
            {"address":a(7),"symbol":"AERO","decimals":18,"raw":"5","amount":"0","registered_in":"feed_only"},
            {"address":a(8),"symbol":"ZERO","decimals":18,"raw":"0","amount":"0","registered_in":"rootfile"},
            {"address":a(9),"symbol":"SPAM","decimals":18,"raw":"9","amount":"0","registered_in":"discovered"},
            {"address":a(10),"symbol":"NODEC","raw":"9","amount":"9","registered_in":"both"},
            {"address":weth().to_checksum(None),"symbol":"WETH","decimals":18,"raw":"9","amount":"0","registered_in":"both"},
            {"address":a(11),"symbol":"bad\u{202e}sym","decimals":6,"raw":"9","amount":"0","registered_in":"both"}
        ])
        .to_string();
        let held = held_tokens(Some(&rows), weth());
        let got: Vec<_> = held.iter().map(|t| (t.address, t.symbol.clone())).collect();
        assert_eq!(
            got,
            vec![
                (Address::repeat_byte(7), Some("AERO".to_string())),
                (Address::repeat_byte(11), None),
            ]
        );
        assert!(held_tokens(None, weth()).is_empty());
        assert!(held_tokens(Some("not json"), weth()).is_empty());
    }
}

/// Enabling a protection plan is the user's approval of its spend; the
/// low-guardian text never presents it as the agent's own step.
#[cfg(feature = "write")]
#[test]
fn a_low_guardian_names_the_owners_approval_before_enable() {
    use alloy::primitives::Address;
    let status = super::role_status(
        crate::setup::GasRole::Guardian,
        Some(Address::repeat_byte(3)),
        Some(U256::ZERO),
        Some(1_000_000_000),
        None,
    );
    let action = status["action"].as_str().expect("action");
    assert_eq!(action, super::GUARDIAN_LOW_ACTION);
    let enable = action
        .find("enable_guardian_protection")
        .expect("enable named");
    let approval = action
        .find("show the user the plan")
        .expect("plan shown first");
    assert!(approval < enable, "{action}");
    assert!(
        action[enable..].starts_with("enable_guardian_protection only after they approve it"),
        "{action}"
    );
    // "No owner step" is said only of fund_guardian, before the plan path.
    assert!(action.find("no owner step").unwrap() < approval, "{action}");
    assert!(!action.contains("itself"), "{action}");
}

/// fund_guardian says "fix this yourself" only when the row's swappable check
/// found a token.
#[test]
fn fund_guardian_refusal_follows_the_rows_swap_check() {
    use super::fund_guardian_wrapped_refusal as refusal;
    use serde_json::json;
    let row = |swap: &[Option<String>]| {
        json!({"sufficient_wrapped_balance":false,
            "agent_next":gas_top_up_agent_next("ETH", U256::from(5u64), Some(U256::ZERO), swap)})
    };
    let found = row(&[Some("AERO".into())]);
    assert!(refusal(Some(&found)).contains("you can fix this yourself with no owner step"));
    let none = row(&[]);
    let text = refusal(Some(&none));
    assert!(!text.contains("yourself"), "{text}");
    assert!(
        text.contains("no token it holds passed the swap check"),
        "{text}"
    );
    let unread = json!({"sufficient_wrapped_balance":null,"agent_next":null});
    for r in [Some(&unread), None] {
        let text = refusal(r);
        assert!(text.contains("could not be read"), "{text}");
        assert!(!text.contains("yourself"), "{text}");
    }
}
