//! The Safe-paid Gas Top Up as the spending plan's first line, and the "signed totals + 2x" line
//! caps. No network here.
use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000;
const KEY: &[u8] = &[0x4b; 32];
const MILLI: u128 = 1_000_000_000_000_000; // 0.001 ETH
const OPERATOR: Address = Address::repeat_byte(9);
const SAFE: Address = Address::repeat_byte(7);
const USDC: Address = Address::repeat_byte(0x55);

fn eth(milli_tenths: u128) -> U256 {
    // tenths of a milli-ETH: 8 -> 0.0008 ETH
    U256::from(milli_tenths * MILLI / 10)
}

fn route(chain: &str, chain_id: u64, amount: U256, fee: U256, reserve: U256) -> Line {
    Line {
        id: format!("gas_route:{chain}"),
        kind: Kind::GasRoute,
        chain: chain.into(),
        chain_id,
        from_chain: "base".into(),
        recipient: Some(OPERATOR),
        endpoint: None,
        safe_address: Some(SAFE),
        amount_cap: amount,
        deliver_cap: Some(amount),
        fee_cap: fee,
        reserve_kept: reserve,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    }
}

fn routes() -> Vec<Line> {
    vec![
        route("mainnet", 1, eth(20), eth(1), eth(3)),
        route("hyperevm", 999, eth(10), eth(1), eth(3)),
    ]
}

fn terms(calls: u64, swap: bool) -> TopUpTerms {
    TopUpTerms {
        action: "gas_top_up.unwrap_and_transfer_native_fixed.operator".into(),
        wrapped: Address::repeat_byte(4),
        per_call: eth(10),
        calls,
        swap: swap.then(|| SwapTerms {
            token: USDC,
            symbol: "USDC".into(),
            decimals: 6,
            max_in: U256::from(9_123_456u64),
        }),
    }
}

/// About 0.0008 ETH on the agent's Base wallet; the plan's Base spends at their signed maxima are
/// 0.0020 + 0.0010 + fees + the reserve. The top-up covers exactly that, in whole Gas Top Up sends.
#[test]
fn a_short_agent_gets_a_top_up_sized_from_the_plans_own_maxima() {
    let lines = routes();
    let balance = eth(8);
    let per_action = eth(1) / U256::from(10u8); // 0.00001 ETH per call
    // Without the top-up's own fee: 3.0 + 0.2 + 0.3 (largest reserve) - 0.8.
    assert_eq!(
        base_need(lines.iter(), U256::ZERO, balance),
        eth(35) - balance
    );
    let s = size_top_up(&lines, balance, eth(10), per_action, Some(U256::ZERO))
        .unwrap()
        .unwrap();
    // 0.0027 short + fees for a swap and the calls: three sends of 0.001.
    assert_eq!(s.calls, 3);
    assert!(
        s.swap,
        "the Safe holds no wrapped native, so it swaps first"
    );
    assert_eq!(s.fee, per_action * U256::from(4u8));
    assert!(U256::from(s.calls) * eth(10) >= base_need(lines.iter(), s.fee, balance));
    // Holding enough wrapped native: no swap, one fee fewer.
    let held = size_top_up(&lines, balance, eth(10), per_action, Some(eth(30)))
        .unwrap()
        .unwrap();
    assert!(!held.swap);
    assert_eq!(held.fee, per_action * U256::from(3u8));
    // Enough on the agent's wallet: no top-up at all.
    assert_eq!(
        size_top_up(&lines, eth(40), eth(10), per_action, Some(U256::ZERO)),
        Ok(None)
    );
}

/// A send's fee cap above what each send brings never closes the gap; the plan says so instead of
/// sizing forever.
#[test]
fn sends_that_cost_more_than_they_bring_are_refused_plainly() {
    let lines = routes();
    for fee in [eth(10), eth(24)] {
        assert_eq!(
            size_top_up(&lines, eth(8), eth(10), fee, Some(U256::ZERO)),
            Err(SafeCannot::SendsCostMore)
        );
    }
    assert_eq!(
        size_top_up(&lines, eth(8), U256::ZERO, eth(1), None),
        Err(SafeCannot::SendsCostMore)
    );
    // Nothing needed wins over a dear send.
    assert_eq!(
        size_top_up(&lines, eth(40), eth(10), eth(24), None),
        Ok(None)
    );
    let s = safe_cannot_pay(SafeCannot::SendsCostMore, eth(27));
    assert!(s.contains("yourself") && s.contains("0.0027 ETH"), "{s}");
    assert!(
        crate::onboard::owner_words::jargon(&s, &[]).is_empty(),
        "{s}"
    );
    assert_eq!(SafeCannot::SendsCostMore.options(), &["send_yourself"]);
}

#[test]
fn only_the_agents_open_base_spends_count() {
    let mut lines = routes();
    // The guardian on another network is paid from the agent's gas there.
    let mut other = route("hyperevm", 999, eth(50), eth(5), eth(9));
    other.id = "guardian:hyperevm".into();
    other.kind = Kind::Guardian;
    other.from_chain = "hyperevm".into();
    lines.push(other);
    // An earlier top-up line never counts towards itself.
    lines.push(top_up_line(OPERATOR, SAFE, terms(2, false), eth(1)));
    assert_eq!(base_need(lines.iter(), U256::ZERO, U256::ZERO), eth(35));
}

#[test]
fn the_top_up_line_names_the_agent_the_safe_and_its_maxima() {
    let line = top_up_line(OPERATOR, SAFE, terms(3, true), eth(1));
    assert_eq!(line.id, TOP_UP_ID);
    assert_eq!(line.kind, Kind::SafeTopUp);
    assert_eq!(
        (line.chain.as_str(), line.from_chain.as_str()),
        ("base", "base")
    );
    assert_eq!(line.chain_id, 8453);
    assert_eq!(line.recipient, Some(OPERATOR));
    assert_eq!(line.safe_address, Some(SAFE));
    assert_eq!(line.amount_cap, eth(30));
    assert_eq!(line.reserve_kept, U256::ZERO);
}

/// (f) The words and the signed text state the amount, the token it is
/// swapped from and the most it may cost, rounded up, never below.
#[test]
fn the_words_and_the_signed_text_state_amount_token_and_maxima() {
    let line = top_up_line(OPERATOR, SAFE, terms(3, true), eth(1));
    let words = line_words(&line);
    assert!(words.contains("Your Safe sends up to 0.003 ETH"), "{words}");
    assert!(words.contains("agent's wallet on Base"), "{words}");
    assert!(words.contains("swapping up to 9.13 USDC"), "{words}");
    assert!(words.contains("Network fees up to 0.0001 ETH"), "{words}");
    assert!(!words.contains("0x"), "{words}");
    let mut lines = vec![line];
    lines.extend(routes());
    let signed = signed_lines(&lines);
    let base = signed.iter().find(|l| l.starts_with("Base:")).unwrap();
    assert!(
        base.contains("your Safe tops up your agent up to 0.003 ETH, swapping up to 9.13 USDC"),
        "{signed:?}"
    );
    assert!(base.contains("fees up to 0.0001 ETH"), "{signed:?}");
    // Without a swap, no token is named.
    let plain = line_words(&top_up_line(OPERATOR, SAFE, terms(2, false), eth(1)));
    assert!(!plain.contains("swapping"), "{plain}");
    // The chat sentence and the page carry the same line first.
    let record = Record::new(Terms::new(OPERATOR, lines, NOW)).unwrap();
    let public = public(&record, NOW);
    let base = public["networks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["chain"] == "base")
        .unwrap();
    assert_eq!(base["lines"][0]["kind"], "safe_top_up");
    assert!(
        public["chat_sentence"]
            .as_str()
            .unwrap()
            .contains("Your Safe sends up to 0.003 ETH")
    );
}

#[test]
fn token_amounts_round_up_to_three_significant_digits() {
    assert_eq!(
        token_units(U256::from(9_123_456u64), 6, "USDC"),
        "9.13 USDC"
    );
    assert_eq!(token_units(U256::from(9_000_000u64), 6, "USDC"), "9 USDC");
    assert_eq!(token_units(U256::from(1u64), 6, "USDC"), "0.000001 USDC");
    assert_eq!(
        token_units(U256::from(123_456_789u64), 6, "USDC"),
        "124 USDC"
    );
}

/// A different shortfall, swap or token is a different plan: its digest (what the owner signs)
/// changes, so a signature over the old one is refused.
#[test]
fn the_digest_changes_with_the_shortfall_and_the_route() {
    let digest = |t: TopUpTerms| {
        let mut lines = vec![top_up_line(OPERATOR, SAFE, t, eth(1))];
        lines.extend(routes());
        Terms::new(OPERATOR, lines, NOW).digest().unwrap()
    };
    let base = digest(terms(3, true));
    assert_eq!(base, digest(terms(3, true)));
    assert_ne!(base, digest(terms(4, true)), "a larger shortfall");
    assert_ne!(base, digest(terms(3, false)), "no swap");
    let mut other = terms(3, true);
    other.swap.as_mut().unwrap().token = Address::repeat_byte(0x66);
    assert_ne!(base, digest(other), "another token");
}

/// Lines without the new field keep their digest: the field is left out when absent.
#[test]
fn a_line_without_a_top_up_serializes_as_before() {
    let v = serde_json::to_value(route("mainnet", 1, eth(1), eth(1), eth(1))).unwrap();
    assert!(v.get("top_up").is_none(), "{v}");
}

/// (c) Retries reuse one reference and one key per send.
#[test]
fn the_reference_carries_the_calls_and_the_keys_are_stable() {
    let digest = B256::repeat_byte(3);
    let r = top_up_reference(digest, 3);
    assert_eq!(r, top_up_reference(digest, 3));
    assert_ne!(r, top_up_reference(digest, 2));
    assert_ne!(r, top_up_reference(B256::repeat_byte(4), 3));
    assert_eq!(parse_top_up_reference(&r).map(|(_, c)| c), Some(3));
    assert_eq!(parse_top_up_reference("0x12"), None);
    let (swap, calls) = top_up_keys(&r);
    assert_eq!(calls.len(), 3);
    assert_eq!(top_up_keys(&r), (swap.clone(), calls.clone()));
    assert!(swap.starts_with("plan-top-up-swap-"));
    let mut all = calls.clone();
    all.push(swap);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 4, "every send has its own key");
}

#[test]
fn the_fresh_top_up_fits_its_line_and_more_calls_do_not() {
    let line = top_up_line(OPERATOR, SAFE, terms(3, true), eth(1));
    let fresh = |calls: u64, fee: U256| Fresh {
        chain_id: 8453,
        recipient: OPERATOR,
        endpoint: None,
        amount: eth(10) * U256::from(calls),
        planned: U256::ZERO,
        deliver: None,
        fee,
        fee_cap: fee,
        deliver_cap: None,
        reserve_kept: U256::ZERO,
        payer_balance: Some(eth(8)),
    };
    assert!(authorize(&line, &fresh(3, eth(1))).is_ok());
    assert!(authorize(&line, &fresh(2, eth(1))).is_ok());
    assert!(authorize(&line, &fresh(4, eth(1))).unwrap_err().cost_rose);
    assert!(
        authorize(&line, &fresh(3, eth(2))).unwrap_err().cost_rose,
        "fees above the line"
    );
    let mut elsewhere = fresh(3, eth(1));
    elsewhere.recipient = Address::repeat_byte(0x99);
    assert!(!authorize(&line, &elsewhere).unwrap_err().cost_rose);
}

/// (d) The Safe can't pay: the words name the Safe route first when it can
/// be fixed, then sending by hand, with the amount.
#[test]
fn a_safe_that_cannot_pay_names_both_ways_safe_first() {
    let need = eth(27);
    let no_package = safe_cannot_pay(SafeCannot::NoGasTopUp, need);
    let safe_at = no_package.find("Gas Top Up").unwrap();
    let hand_at = no_package.find("yourself").unwrap();
    assert!(safe_at < hand_at, "{no_package}");
    assert!(no_package.contains("0.0027 ETH"), "{no_package}");
    let empty = safe_cannot_pay(SafeCannot::NothingToSwap, need);
    assert!(empty.find("Safe").unwrap() < empty.find("yourself").unwrap());
    for why in [SafeCannot::NoSafe, SafeCannot::AgentCannotPayCalls] {
        let s = safe_cannot_pay(why, need);
        assert!(s.contains("yourself") && s.contains("0.0027 ETH"), "{s}");
    }
    for why in [
        SafeCannot::NoSafe,
        SafeCannot::NoGasTopUp,
        SafeCannot::NothingToSwap,
        SafeCannot::AgentCannotPayCalls,
        SafeCannot::SendsCostMore,
    ] {
        let s = safe_cannot_pay(why, need);
        assert!(
            crate::onboard::owner_words::jargon(&s, &[]).is_empty(),
            "{s}"
        );
        assert!(!s.contains('_') && !s.contains("0x"), "{s}");
    }
    assert_eq!(
        SafeCannot::NoGasTopUp.options(),
        &["install_gas_top_up", "send_yourself"]
    );
    assert_eq!(
        SafeCannot::NothingToSwap.options(),
        &["fund_safe", "send_yourself"]
    );
    assert_eq!(SafeCannot::NoSafe.options(), &["send_yourself"]);
}

/// Every route line cap is at least twice the cost at planning, its network fee cap included.
#[test]
fn route_line_caps_are_at_least_twice_the_cost_at_planning() {
    let plan = |value_cap: u64, max_value: u64, fee_cap: u64, fee_now: u64| {
        json!({"value_cap_raw": value_cap.to_string(), "fee_now_raw": fee_now.to_string(),
            "consent": {"max_value_raw": max_value.to_string(), "fee_cap_raw": fee_cap.to_string()}})
    };
    // A value cap below twice the quote's ceiling is raised to it.
    assert_eq!(
        route_line_caps(&plan(150, 101, 150, 100)).unwrap(),
        (U256::from(202u64), U256::from(200u64))
    );
    // A larger planner figure stays.
    assert_eq!(
        route_line_caps(&plan(300, 101, 250, 100)).unwrap(),
        (U256::from(300u64), U256::from(250u64))
    );
    assert!(route_line_caps(&json!({})).is_err());
}

#[test]
fn a_plan_with_a_top_up_stays_one_record_with_one_digest() {
    let mut lines = vec![top_up_line(OPERATOR, SAFE, terms(3, true), eth(1))];
    lines.extend(routes());
    let mut record = Record::new(Terms::new(OPERATOR, lines, NOW)).unwrap();
    record.approve(record.digest, NOW, KEY).unwrap();
    assert_eq!(record.status(NOW), Status::Active);
    assert!(record.may_send(TOP_UP_ID, NOW, KEY).is_ok());
    assert!(record.covers(Kind::SafeTopUp, "base", NOW));
}

// ── Gas Top Up 0.1.5, the published bytes ─────────

const GAS_TOP_UP_0_1_5: &str =
    include_str!("../../tests/fixtures/dialectic-gas-top-up-0.1.5.manifest.json");
const GAS_TOP_UP_0_1_5_SHA256: &str =
    "a79de37c0f475267fb93a551e708a98e0a9d461049e79cfb9aa0f8f59004f84e";

/// The signed Base amounts of 0.1.5: (operator, guardian), from the
/// curator-verified manifest, by recipient rather than by label.
fn signed_base_amounts() -> (U256, U256) {
    use sha2::Digest as _;
    assert_eq!(
        hex::encode(sha2::Sha256::digest(GAS_TOP_UP_0_1_5.as_bytes())),
        GAS_TOP_UP_0_1_5_SHA256,
        "the fixture must be the published bytes, unchanged"
    );
    let v: serde_json::Value = serde_json::from_str(GAS_TOP_UP_0_1_5).unwrap();
    let m = crate::packages::verify_manifest(&v).expect("Gas Top Up 0.1.5 verifies");
    assert_eq!(m.version, "0.1.5");
    let base = m.chain_section(8453).unwrap();
    let amount_to = |to: &str| {
        let mut it = base
            .positions
            .iter()
            .filter(|p| p.vars.get("to").and_then(|v| v.as_str()) == Some(to));
        let p = it.next().unwrap();
        assert!(it.next().is_none(), "one {to} position");
        p.vars["amount"].as_str().unwrap().parse::<U256>().unwrap()
    };
    (
        amount_to("${config.operator_address}"),
        amount_to("${config.guardian_address}"),
    )
}

#[test]
fn the_published_gas_top_up_0_1_5_signs_the_base_amounts() {
    assert_eq!(
        signed_base_amounts(),
        (
            U256::from(2_000_000_000_000_000u64),
            U256::from(1_000_000_000_000_000u64)
        )
    );
}

/// Plan sizing and the `safe_top_up:base` line with the signed Base operator amount as the per-send
/// amount: route lines carry 2x their planning cost (value and fee), the top-up covers those signed
/// maxima plus the reserve and its own fees in whole 0.002 ETH sends, and no fewer sends would do.
#[test]
fn with_gas_top_up_0_1_5_the_plan_and_its_safe_top_up_size_from_signed_totals_with_2x_caps() {
    let (per_call, guardian) = signed_base_amounts();
    // A route planned at `max_value` / `fee_now` on Base, with the planner's own value cap a little
    // above the quote.
    let planned = |id: &str, chain_id: u64, max_value: u64, fee_now: u64| {
        let quote = json!({
            "value_cap_raw": (max_value + max_value / 10).to_string(),
            "fee_now_raw": fee_now.to_string(),
            "consent": {"max_value_raw": max_value.to_string(),
                "fee_cap_raw": (fee_now + fee_now / 2).to_string()}});
        let (amount, fee) = route_line_caps(&quote).unwrap();
        assert!(amount >= U256::from(max_value) * U256::from(2u8), "{id}");
        assert!(fee >= U256::from(fee_now) * U256::from(2u8), "{id}");
        route(id, chain_id, amount, fee, eth(3))
    };
    let lines = vec![
        planned("mainnet", 1, 1_000_000_000_000_000, 20_000_000_000_000),
        planned("hyperevm", 999, 500_000_000_000_000, 20_000_000_000_000),
    ];
    assert_eq!(lines[0].amount_cap, U256::from(2_000_000_000_000_000u64));
    assert_eq!(lines[0].fee_cap, U256::from(40_000_000_000_000u64));
    let balance = eth(8); // 0.0008 ETH on the agent's Base wallet
    let per_action = U256::from(10_000_000_000_000u64); // 0.00001 ETH
    let s = size_top_up(&lines, balance, per_call, per_action, Some(U256::ZERO))
        .unwrap()
        .expect("the agent is short");
    assert!(s.swap, "no wrapped native in the Safe: swap first");
    assert_eq!(s.fee, per_action * U256::from(s.calls + 1));
    // The need is the plan's own signed maxima: 2x values + 2x fees + the
    // largest reserve + the top-up's fees, less the balance.
    let need = base_need(lines.iter(), s.fee, balance);
    assert_eq!(
        need,
        U256::from(2_000_000_000_000_000u64 + 40_000_000_000_000)
            + U256::from(1_000_000_000_000_000u64 + 40_000_000_000_000)
            + eth(3)
            + s.fee
            - balance
    );
    assert_eq!(s.calls, 2);
    assert!(per_call * U256::from(s.calls) >= need);
    assert!(
        per_call * U256::from(s.calls - 1) < need,
        "whole sends, no more"
    );

    let terms = TopUpTerms {
        action: "gas_top_up.unwrap_and_transfer_native_fixed.operator".into(),
        wrapped: "0x4200000000000000000000000000000000000006"
            .parse()
            .unwrap(),
        per_call,
        calls: s.calls,
        swap: None,
    };
    let line = top_up_line(OPERATOR, SAFE, terms, s.fee);
    assert_eq!(line.id, "safe_top_up:base");
    assert_eq!(line.amount_cap, U256::from(4_000_000_000_000_000u64));
    assert_ne!(
        line.amount_cap,
        guardian * U256::from(s.calls),
        "the operator's amount"
    );
    let words = line_words(&line);
    assert!(words.contains("Your Safe sends up to 0.004 ETH"), "{words}");
    let mut all = vec![line];
    all.extend(lines);
    let signed = signed_lines(&all);
    let base = signed.iter().find(|l| l.starts_with("Base:")).unwrap();
    assert!(
        base.contains("your Safe tops up your agent up to 0.004 ETH"),
        "{signed:?}"
    );
    // The agent alone could already pay at 2x: no top-up line at all.
    assert_eq!(
        size_top_up(
            &all[1..],
            need + balance,
            per_call,
            per_action,
            Some(U256::ZERO)
        ),
        Ok(None)
    );
}

/// A Gas Top Up that makes the wallet wait between two top-ups: the plan sizes ONE send, or
/// says what one send does not cover. Without a wait the same need is still several sends.
#[test]
fn a_top_up_that_waits_between_sends_is_planned_as_one_send() {
    let lines = routes();
    let per_action = eth(1) / U256::from(10u8);
    let wait = Some(28_800u64);
    // Needs 2.7 (+ fees): three sends of 1.0 without a wait.
    let several = size_top_up(&lines, eth(8), eth(10), per_action, Some(eth(30)))
        .unwrap()
        .unwrap();
    assert!(several.calls > 1, "{several:?}");
    // With a wait: one send can't cover it, and the refusal names the send and the rest.
    let short = size_top_up_with_wait(&lines, eth(8), eth(10), per_action, Some(eth(30)), wait)
        .unwrap_err();
    let need = base_need(lines.iter(), per_action, eth(8));
    assert_eq!(
        short,
        SafeCannot::OneSendShort {
            interval: 28_800,
            per_call: eth(10),
            uncovered: need - eth(10),
        }
    );
    assert_eq!(short.options(), ["send_yourself"]);
    let said = safe_cannot_pay(short, need);
    assert!(
        said.ends_with(
            "One top-up of 0.001 ETH can be sent now. The rest needs gas sent to the wallet directly."
        ),
        "{said}"
    );
    // Once the rest has arrived, one send covers it: exactly one, never more.
    let SafeCannot::OneSendShort { uncovered, .. } = short else {
        unreachable!()
    };
    let one = size_top_up_with_wait(
        &lines,
        eth(8) + uncovered,
        eth(10),
        per_action,
        Some(eth(30)),
        wait,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        one,
        TopUpSizing {
            calls: 1,
            fee: per_action,
            swap: false
        }
    );
    // A swap first when the Safe holds less than the one send; its fee counts.
    let swapped = size_top_up_with_wait(
        &lines,
        eth(8) + uncovered + per_action,
        eth(10),
        per_action,
        Some(eth(3)),
        wait,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        swapped,
        TopUpSizing {
            calls: 1,
            fee: per_action * U256::from(2u8),
            swap: true
        }
    );
    // Nothing needed, and a send dearer than it brings, read as without a wait.
    assert_eq!(
        size_top_up_with_wait(&lines, eth(40), eth(10), per_action, None, wait),
        Ok(None)
    );
    assert_eq!(
        size_top_up_with_wait(&lines, eth(8), eth(10), eth(10), None, wait),
        Err(SafeCannot::SendsCostMore)
    );
    // The Safe topped up too recently: the approved sentence, then the way on.
    let waits = safe_cannot_pay(
        SafeCannot::TopUpWaits {
            interval: 28_800,
            next_at: Some(u64::try_from(chrono::Utc::now().timestamp()).unwrap() + 3_600),
        },
        eth(27),
    );
    assert!(
        waits.contains("The next gas top-up for this wallet is possible at ")
            && waits.contains(
                " UTC. To continue now, send 0.0027 ETH to the agent's wallet on Base yourself."
            ),
        "{waits}"
    );
}
