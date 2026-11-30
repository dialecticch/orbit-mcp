//! The funding plan's rules, without a network.
use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000;
const KEY: &[u8] = &[0x4b; 32];
fn a(b: u8) -> Address {
    Address::repeat_byte(b)
}
fn wei(n: u64) -> U256 {
    U256::from(n)
}

fn route_line() -> Line {
    Line {
        id: "gas_route:hyperevm".into(),
        kind: Kind::GasRoute,
        chain: "hyperevm".into(),
        chain_id: 999,
        from_chain: "base".into(),
        recipient: Some(a(1)),
        endpoint: None,
        safe_address: Some(a(7)),
        amount_cap: wei(1_000),
        deliver_cap: Some(wei(900)),
        fee_cap: wei(100),
        reserve_kept: wei(200),
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    }
}
fn guardian_line() -> Line {
    Line {
        id: "guardian:base".into(),
        kind: Kind::Guardian,
        chain: "base".into(),
        chain_id: 8453,
        from_chain: "base".into(),
        recipient: Some(a(2)),
        endpoint: None,
        safe_address: Some(a(7)),
        amount_cap: wei(300),
        deliver_cap: None,
        fee_cap: wei(20),
        reserve_kept: wei(200),
        gas_ceiling: Some(wei(10)),
        relay_fee_cap: None,
        top_up: None,
    }
}
fn access_line(recipient: Option<Address>) -> Line {
    Line {
        id: "package_access:base".into(),
        kind: Kind::PackageAccess,
        chain: "base".into(),
        chain_id: 8453,
        from_chain: "base".into(),
        recipient,
        endpoint: Some("https://feeds.example".into()),
        safe_address: Some(a(7)),
        amount_cap: wei(400),
        deliver_cap: None,
        fee_cap: wei(30),
        reserve_kept: wei(200),
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    }
}
fn record() -> Record {
    Record::new(Terms::new(
        a(9),
        vec![route_line(), guardian_line(), access_line(Some(a(3)))],
        NOW,
    ))
    .unwrap()
}
/// A route step priced at plan time: fee 50 at today's price (cap 100 is
/// the plan's budget at twice the price), balance well above the reserve.
fn fresh_route() -> Fresh {
    Fresh {
        chain_id: 999,
        recipient: a(1),
        endpoint: None,
        amount: wei(1_000),
        planned: wei(1_000),
        deliver: Some(wei(900)),
        deliver_cap: Some(wei(900)),
        fee: wei(50),
        fee_cap: wei(100),
        reserve_kept: wei(200),
        payer_balance: Some(wei(5_000)),
    }
}

#[test]
fn nothing_is_sent_before_the_owner_approves_this_exact_plan() {
    let mut r = record();
    assert_eq!(r.status(NOW), Status::AwaitingApproval);
    assert_eq!(
        r.may_send("gas_route:hyperevm", NOW, KEY).unwrap_err(),
        NOT_APPROVED
    );
    assert_eq!(
        r.approve(B256::repeat_byte(7), NOW, KEY).unwrap_err(),
        CHANGED
    );
    assert!(r.approval.is_none());
    let digest = r.digest;
    r.approve(digest, NOW + 1, KEY).unwrap();
    assert_eq!(r.status(NOW + 1), Status::Active);
    assert_eq!(
        r.may_send("gas_route:hyperevm", NOW + 1, KEY).unwrap().id,
        "gas_route:hyperevm"
    );
}

#[test]
fn an_approval_written_without_the_owner_key_is_refused() {
    // The approval on disk carries a tag only the owner page's key gives.
    let mut r = record();
    let d = r.digest;
    r.approve(d, NOW, &[0x0e; 32]).unwrap();
    assert_eq!(r.validate(KEY).unwrap_err(), UNVERIFIED_APPROVAL);
    assert_eq!(
        r.may_send("guardian:base", NOW, KEY).unwrap_err(),
        UNVERIFIED_APPROVAL
    );
    let mut forged = record();
    forged.approval = Some(Approval {
        at: NOW,
        tag: B256::repeat_byte(1),
    });
    assert_eq!(forged.validate(KEY).unwrap_err(), UNVERIFIED_APPROVAL);
    // Moving the approval time breaks the tag too.
    let mut moved = record();
    moved.approve(d, NOW, KEY).unwrap();
    moved.approval.as_mut().unwrap().at += 1;
    assert_eq!(moved.validate(KEY).unwrap_err(), UNVERIFIED_APPROVAL);
}

#[test]
fn the_digest_covers_every_cap_destination_safe_ceiling_and_the_expiry() {
    let base = record().digest;
    let changed = |f: &dyn Fn(&mut Terms)| {
        let mut t = record().terms;
        f(&mut t);
        t.digest().unwrap()
    };
    assert_ne!(changed(&|t| t.lines[0].amount_cap = wei(1_001)), base);
    assert_ne!(changed(&|t| t.lines[0].deliver_cap = Some(wei(901))), base);
    assert_ne!(changed(&|t| t.lines[0].fee_cap = wei(101)), base);
    assert_ne!(changed(&|t| t.lines[0].reserve_kept = wei(199)), base);
    assert_ne!(changed(&|t| t.lines[1].recipient = Some(a(4))), base);
    assert_ne!(changed(&|t| t.lines[1].safe_address = Some(a(8))), base);
    assert_ne!(changed(&|t| t.lines[1].gas_ceiling = Some(wei(11))), base);
    assert_ne!(
        changed(&|t| t.lines[2].endpoint = Some("https://other.example".into())),
        base
    );
    assert_ne!(changed(&|t| t.expires_at -= 1), base);
    assert_ne!(
        changed(&|t| {
            t.lines.pop();
        }),
        base
    );
}

#[test]
fn a_saved_plan_altered_after_approval_sends_nothing() {
    let mut r = record();
    let d = r.digest;
    r.approve(d, NOW, KEY).unwrap();
    r.terms.lines[0].amount_cap = wei(5_000);
    assert_eq!(
        r.may_send("gas_route:hyperevm", NOW, KEY).unwrap_err(),
        CHANGED
    );
    let mut long = Terms::new(a(9), vec![route_line()], NOW);
    long.expires_at = NOW + TTL + 1;
    assert!(Record::new(long).is_err());
}

#[test]
fn the_plan_expires_after_24_hours_or_once_complete() {
    let mut r = record();
    let d = r.digest;
    r.approve(d, NOW, KEY).unwrap();
    assert_eq!(r.status(NOW + TTL - 1), Status::Active);
    assert_eq!(r.status(NOW + TTL), Status::Expired);
    assert_eq!(
        r.may_send("guardian:base", NOW + TTL, KEY).unwrap_err(),
        EXPIRED
    );
    let mut late = record();
    let d = late.digest;
    assert_eq!(late.approve(d, NOW + TTL, KEY).unwrap_err(), EXPIRED);

    for id in ["gas_route:hyperevm", "guardian:base"] {
        r.mark(
            id,
            LineState::Sent {
                reference: "x".into(),
                at: NOW,
            },
        );
    }
    assert_eq!(r.status(NOW + 5), Status::Active);
    assert!(r.may_send("guardian:base", NOW + 5, KEY).is_err());
    // An attempted line is still open (recovered under its reference).
    r.mark(
        "package_access:base",
        LineState::Attempted {
            reference: "y".into(),
            at: NOW,
        },
    );
    assert_eq!(r.status(NOW + 5), Status::Active);
    assert!(r.has_open_attempt());
    r.mark("package_access:base", LineState::NotNeeded { at: NOW });
    assert_eq!(r.status(NOW + 5), Status::Complete);
    assert_eq!(
        r.may_send("package_access:base", NOW + 5, KEY).unwrap_err(),
        COMPLETE
    );
}

#[test]
fn a_stopped_plan_says_cost_only_when_a_cost_rose() {
    let mut r = record();
    let d = r.digest;
    r.approve(d, NOW, KEY).unwrap();
    r.stop(Outside::changed(
        "The Safe on Base is outside the plan you approved.",
    ));
    assert_eq!(r.status(NOW), Status::Stopped);
    assert_eq!(
        r.may_send("guardian:base", NOW, KEY).unwrap_err(),
        STOPPED_CHANGED
    );
    assert_eq!(r.approve(d, NOW, KEY).unwrap_err(), STOPPED_CHANGED);
    let p = public(&r, NOW);
    assert_eq!(p["stopped"], STOPPED_CHANGED);
    assert!(p["stopped_detail"].as_str().unwrap().contains("Safe"));

    let mut c = record();
    c.stop(Outside::cost(
        "The network fee on Base is outside the plan you approved.",
    ));
    assert_eq!(public(&c, NOW)["stopped"], STOPPED_COST);
    assert_eq!(public(&c, NOW)["note"], STOPPED_COST);
}

#[test]
fn gas_moving_down_or_up_within_the_caps_is_authorised() {
    // The line's fee cap is the plan-time budget at twice that day's price; what is checked is what
    // the step may actually pay now.
    let line = route_line();
    authorize(&line, &fresh_route()).unwrap();
    // Gas down: a lower fee and a lower own reserve; the balance still covers.
    let down = Fresh {
        fee: wei(40),
        reserve_kept: wei(160),
        ..fresh_route()
    };
    authorize(&line, &down).unwrap();
    // Gas up but within the cap: a higher fee and a higher own reserve.
    let up = Fresh {
        fee: wei(99),
        reserve_kept: wei(240),
        ..fresh_route()
    };
    authorize(&line, &up).unwrap();
    // A cheaper quote is fine too.
    let cheaper = Fresh {
        amount: wei(800),
        planned: wei(800),
        deliver: Some(wei(700)),
        ..fresh_route()
    };
    authorize(&line, &cheaper).unwrap();
}

#[test]
fn the_reserve_is_judged_on_the_real_balance() {
    let line = route_line();
    // 1000 sent + 100 worst-case fee (the line) + 200 shown reserve = 1300.
    let exact = Fresh {
        payer_balance: Some(wei(1_300)),
        ..fresh_route()
    };
    authorize(&line, &exact).unwrap();
    let short = Fresh {
        payer_balance: Some(wei(1_299)),
        ..fresh_route()
    };
    let err = authorize(&line, &short).unwrap_err();
    assert!(
        !err.cost_rose && err.detail.starts_with("The reserve"),
        "{err:?}"
    );
    // Without a balance, the step's own reserve must be at least the one shown.
    let no_balance = Fresh {
        payer_balance: None,
        reserve_kept: wei(199),
        ..fresh_route()
    };
    assert!(authorize(&line, &no_balance).is_err());
    let own = Fresh {
        payer_balance: None,
        reserve_kept: wei(200),
        ..fresh_route()
    };
    authorize(&line, &own).unwrap();
}

#[test]
fn anything_outside_the_plan_is_refused_and_says_what_moved() {
    let line = route_line();
    let cases: Vec<(Fresh, &str, bool)> = vec![
        (
            Fresh {
                chain_id: 1,
                ..fresh_route()
            },
            "The network",
            false,
        ),
        (
            Fresh {
                recipient: a(5),
                ..fresh_route()
            },
            "Where the money goes",
            false,
        ),
        (
            Fresh {
                recipient: Address::ZERO,
                ..fresh_route()
            },
            "Where the money goes",
            false,
        ),
        (
            Fresh {
                amount: wei(1_001),
                ..fresh_route()
            },
            "The amount",
            true,
        ),
        (
            Fresh {
                deliver: Some(wei(901)),
                ..fresh_route()
            },
            "The amount delivered",
            true,
        ),
        (
            Fresh {
                deliver: None,
                ..fresh_route()
            },
            "The amount delivered",
            false,
        ),
        (
            Fresh {
                fee: wei(101),
                ..fresh_route()
            },
            "The network fee",
            true,
        ),
    ];
    for (fresh, what, cost) in cases {
        let err = authorize(&line, &fresh).unwrap_err();
        assert!(err.detail.starts_with(what), "{err:?}");
        assert_eq!(err.cost_rose, cost, "{err:?}");
        assert!(
            err.detail.contains("outside the plan you approved"),
            "{err:?}"
        );
    }
}

#[test]
fn package_access_is_bound_to_its_payee_or_its_provider_endpoint() {
    let quote = |recipient: Address, endpoint: &str| Fresh {
        chain_id: 8453,
        recipient,
        endpoint: Some(endpoint.into()),
        amount: wei(400),
        planned: wei(100),
        deliver: None,
        deliver_cap: None,
        fee: wei(30),
        fee_cap: wei(30),
        reserve_kept: wei(200),
        payer_balance: Some(wei(1_000)),
    };
    let pinned = access_line(Some(a(3)));
    authorize(&pinned, &quote(a(3), "https://feeds.example")).unwrap();
    assert!(authorize(&pinned, &quote(a(4), "https://feeds.example")).is_err());
    assert!(authorize(&pinned, &quote(a(3), "https://other.example")).is_err());
    // Made before the Safe existed, the payee is the one the provider at the approved endpoint
    // names; the plan says so and caps the amount.
    let unpinned = access_line(None);
    authorize(&unpinned, &quote(a(4), "https://feeds.example")).unwrap();
    assert!(authorize(&unpinned, &quote(a(4), "https://other.example")).is_err());
    let none = Fresh {
        endpoint: None,
        ..quote(a(4), "https://feeds.example")
    };
    assert!(authorize(&unpinned, &none).is_err());
    assert!(line_words(&unpinned).contains("never more than this"));
    assert!(!line_words(&pinned).contains("never more than this"));
}

#[test]
fn steps_are_read_from_each_planner_s_own_answer() {
    // The network is the planner's own, never the line's.
    let route = json!({"to_chain_id": 999, "fee_now_raw": "50", "payer_balance_raw": "5000",
        "consent": {"recipient": a(1), "deliver_raw": "900",
        "max_value_raw": "1000", "fee_cap_raw": "100", "source_reserve_kept_raw": "200"}});
    assert_eq!(fresh_from_gas_route(&route).unwrap(), fresh_route());
    let mut missing = route.clone();
    missing["fee_now_raw"] = serde_json::Value::Null;
    assert!(fresh_from_gas_route(&missing).is_err());

    let guardian = json!({"identity": {"safe": "base-main", "expected_safe": a(7),
        "expected_chain_id": 8453}, "guardian": a(2), "amount_raw": "250",
        "fee_budget_raw": "20", "operator_reserve_raw": "190", "operator_balance_raw": "1000"});
    let f = fresh_from_guardian_funding(&guardian).unwrap();
    assert_eq!(
        (f.chain_id, f.amount, f.planned, f.fee, f.payer_balance),
        (8453, wei(250), wei(250), wei(20), Some(wei(1000)))
    );
}

#[test]
fn the_page_sees_every_spend_per_network_in_plain_words() {
    let r = record();
    let p = public(&r, NOW);
    assert_eq!(p["status"], "awaiting_approval");
    assert_eq!(p["digest"], json!(r.digest));
    let networks = p["networks"].as_array().unwrap();
    let names: Vec<&str> = networks
        .iter()
        .map(|n| n["chain"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["base", "hyperevm"]);
    assert!(
        networks[0]["reserve"]
            .as_str()
            .unwrap()
            .starts_with("Your agent keeps at least")
    );
    let all: Vec<String> = networks
        .iter()
        .flat_map(|n| n["lines"].as_array().unwrap().iter())
        .map(|l| l["words"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(all.len(), 3);
    for w in &all {
        assert!(w.contains("Network fees up to"), "{w}");
        for banned in ["Relay", "WETH", "0x", "curator", "co-owner"] {
            assert!(!w.contains(banned), "{banned} in {w}");
        }
    }
    assert!(
        all.iter().any(|w| w.contains("from Base to HyperEVM")),
        "{all:?}"
    );
}

#[test]
fn progress_saves_only_onto_the_same_plan_and_approval_is_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load(dir.path(), KEY).unwrap(), None);
    let r = record();
    replace(dir.path(), KEY, &r, |current| {
        assert!(current.is_none());
        Ok(())
    })
    .unwrap();
    assert_eq!(load(dir.path(), KEY).unwrap(), Some(r.clone()));
    let approved = approve(dir.path(), KEY, r.digest, NOW).unwrap();
    assert!(approved.approval.is_some());
    assert!(load(dir.path(), KEY).unwrap().unwrap().approval.is_some());
    // Under another key the approval is void: the plan reads as needing approval again (never an
    // error that wedges it), and nothing can be sent under it. A key that isn't 32 bytes never
    // verifies.
    for other in [&[0x0f; 32][..], &KEY[..31], b""] {
        let void = load(dir.path(), other).unwrap().unwrap();
        assert!(void.approval.is_none() && void.approval_void);
        assert_eq!(void.status(NOW + 1), Status::AwaitingApproval);
        assert_eq!(
            void.may_send("gas_route:hyperevm", NOW + 1, other)
                .unwrap_err(),
            NOT_APPROVED
        );
        assert_eq!(public(&void, NOW + 1)["approval_void"], true);
    }
    // ...and it can be approved again with the current key.
    let again = approve(dir.path(), &[0x0f; 32], r.digest, NOW + 2).unwrap();
    assert_eq!(again.status(NOW + 2), Status::Active);
    approve(dir.path(), KEY, r.digest, NOW + 3).unwrap();
    // A newer plan in place: progress of the older one is never written over it.
    let newer = Record::new(Terms::new(a(9), vec![route_line()], NOW + 1)).unwrap();
    replace(dir.path(), KEY, &newer, |_| Ok(())).unwrap();
    assert_eq!(save(dir.path(), KEY, &approved).unwrap_err(), CHANGED);
    // A refusing check keeps what is there.
    assert!(replace(dir.path(), KEY, &r, |_| Err("no".into())).is_err());
    assert_eq!(load(dir.path(), KEY).unwrap(), Some(newer));
    // An altered file is refused.
    let file = dir.path().join(DIR).join("current.json");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("0x3e8", "0x2328")).unwrap();
    assert!(load(dir.path(), KEY).is_err());
    std::fs::write(&file, b"{").unwrap();
    assert!(load(dir.path(), KEY).is_err());
}

#[test]
fn the_package_access_need_is_per_safe_and_cleared() {
    // Keyed by network and Safe, and removed once done.
    let dir = tempfile::tempdir().unwrap();
    note_access_needed(dir.path(), "base", a(7));
    assert!(access_needed(dir.path(), "base", a(7)));
    assert!(!access_needed(dir.path(), "base", a(8)));
    assert!(!access_needed(dir.path(), "hyperevm", a(7)));
    clear_access_needed(dir.path(), "base", a(7));
    assert!(!access_needed(dir.path(), "base", a(7)));
}

#[test]
fn a_step_that_ended_for_good_frees_the_plan() {
    // A final outcome that sent nothing is not open; the plan completes.
    let mut r = record();
    let d = r.digest;
    r.approve(d, NOW, KEY).unwrap();
    r.mark(
        "gas_route:hyperevm",
        LineState::Failed {
            reference: "0x1".into(),
            at: NOW,
            why: "never went through".into(),
            fees_paid: false,
            refund_check: false,
        },
    );
    assert!(!r.states["gas_route:hyperevm"].open());
    for id in ["guardian:base", "package_access:base"] {
        r.mark(id, LineState::NotNeeded { at: NOW });
    }
    // Ended, but not "done": a step didn't go through.
    assert_eq!(r.status(NOW), Status::Unfinished);
    assert!(!r.has_open_attempt());
    assert_eq!(
        r.may_send("guardian:base", NOW, KEY).unwrap_err(),
        UNFINISHED
    );
    let public = public(&r, NOW);
    assert_eq!(public["status"], "unfinished");
    assert_eq!(public["note"], UNFINISHED);
    assert!(!UNFINISHED.contains("done"));
}

#[test]
fn a_route_line_gets_its_planners_delivery_headroom() {
    // The line's delivery cap is the planner's own (the recipient's gas floor at twice the price);
    // the step's delivery is checked on it.
    let route = json!({"to_chain_id": 999, "fee_now_raw": "50", "payer_balance_raw": "5000",
        "deliver_cap_raw": "1300", "consent": {"recipient": a(1), "deliver_raw": "900",
        "max_value_raw": "1000", "fee_cap_raw": "100", "source_reserve_kept_raw": "200"}});
    let f = fresh_from_gas_route(&route).unwrap();
    assert_eq!(
        (f.deliver, f.deliver_cap),
        (Some(wei(900)), Some(wei(1300)))
    );
    let line = Line {
        deliver_cap: f.deliver_cap,
        ..route_line()
    };
    // A later need of 1200 (destination gas up) is within the line.
    let later = Fresh {
        deliver: Some(wei(1200)),
        ..fresh_route()
    };
    authorize(&line, &later).unwrap();
}

#[test]
fn the_reserve_is_judged_on_the_worst_case_fee_the_send_may_pay() {
    // The estimate (50) is within the line, but the send may pay up to its own ceiling held at the
    // line (100); the balance must keep the reserve after that worst case.
    let line = route_line();
    // 1000 sent + 100 worst-case fee + 200 reserve = 1300.
    let enough = Fresh {
        payer_balance: Some(wei(1_300)),
        ..fresh_route()
    };
    authorize(&line, &enough).unwrap();
    // Covers the estimate (1250) but not the worst case: refused.
    let short = Fresh {
        payer_balance: Some(wei(1_299)),
        ..fresh_route()
    };
    let err = authorize(&line, &short).unwrap_err();
    assert!(err.detail.starts_with("The reserve"), "{err:?}");
    // A step whose own ceiling is below the line is judged on its own.
    let own = Fresh {
        fee_cap: wei(60),
        payer_balance: Some(wei(1_260)),
        ..fresh_route()
    };
    authorize(&line, &own).unwrap();
}

/// An access quote at the line's caps, paid from a wallet that keeps the line's reserve.
fn access_quote(amount: u64, fee: u64) -> Fresh {
    Fresh {
        chain_id: 8453,
        recipient: a(3),
        endpoint: Some("https://feeds.example".into()),
        amount: wei(amount),
        planned: wei(100),
        deliver: None,
        deliver_cap: None,
        fee: wei(fee),
        fee_cap: wei(fee),
        reserve_kept: wei(200),
        payer_balance: Some(wei(1_000)),
    }
}

#[test]
fn an_approved_access_line_covers_the_live_price_only_within_its_caps() {
    // One consent for package access. Within the approved line the setup run asks nobody; above it,
    // with no plan, or expired, it asks.
    let mut r = record();
    let d = r.digest;
    let safe = a(7);
    let fits = access_quote(400, 30);
    // Not approved yet: the owner is asked.
    assert!(!access_within_plan(Some(&r), "base", safe, &fits, NOW));
    r.approve(d, NOW, KEY).unwrap();
    assert!(access_within_plan(Some(&r), "base", safe, &fits, NOW + 1));
    // The price or the fee above the approved caps: asked again.
    assert!(!access_within_plan(
        Some(&r),
        "base",
        safe,
        &access_quote(401, 30),
        NOW + 1
    ));
    assert!(!access_within_plan(
        Some(&r),
        "base",
        safe,
        &access_quote(400, 31),
        NOW + 1
    ));
    // Another Safe, another network, no plan, an expired plan: asked.
    assert!(!access_within_plan(Some(&r), "base", a(8), &fits, NOW + 1));
    assert!(!access_within_plan(
        Some(&r),
        "hyperevm",
        safe,
        &fits,
        NOW + 1
    ));
    assert!(!access_within_plan(None, "base", safe, &fits, NOW + 1));
    assert!(!access_within_plan(
        Some(&r),
        "base",
        safe,
        &fits,
        NOW + TTL + 1
    ));
    // A line already done covers nothing more.
    r.mark("package_access:base", LineState::NotNeeded { at: NOW + 1 });
    assert!(!access_within_plan(Some(&r), "base", safe, &fits, NOW + 2));
}

#[test]
fn the_plan_covers_every_chosen_network_and_no_other() {
    // With a choice, exactly the chosen networks, connected or not; without one, the configured
    // networks.
    let configured = vec!["base".to_string(), "mainnet".to_string()];
    let chosen = vec!["hyperevm".to_string(), "base".to_string()];
    assert_eq!(
        plan_networks(configured.clone(), Some(&chosen)),
        vec!["hyperevm", "base"]
    );
    assert_eq!(
        plan_networks(configured.clone(), Some(&[])),
        Vec::<String>::new()
    );
    assert_eq!(plan_networks(configured, None), vec!["base", "mainnet"]);
}

#[test]
fn the_owner_s_chosen_networks_are_recorded_once_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(chosen_networks(dir.path()), None);
    let picked = vec!["HyperEVM".to_string(), "base".into(), "hyperevm".into()];
    assert!(record_chosen_networks(dir.path(), &picked).unwrap());
    assert_eq!(
        chosen_networks(dir.path()).unwrap(),
        vec!["hyperevm", "base"]
    );
    // The same choice again changes nothing.
    assert!(!record_chosen_networks(dir.path(), &picked).unwrap());
    assert!(record_chosen_networks(dir.path(), &["base".to_string()]).unwrap());
    assert_eq!(chosen_networks(dir.path()).unwrap(), vec!["base"]);
    // An empty choice is a choice (Base only), not "none given".
    let fresh = tempfile::tempdir().unwrap();
    assert!(record_chosen_networks(fresh.path(), &[]).unwrap());
    assert_eq!(chosen_networks(fresh.path()), Some(vec![]));
}

#[test]
fn signed_amounts_are_short_and_never_below_the_cap() {
    assert_eq!(
        short_units("base", wei(71_700_000_000_000)),
        "0.0000717 ETH"
    );
    // Rounded up to three significant digits.
    assert_eq!(
        short_units("base", wei(71_712_345_678_901)),
        "0.0000718 ETH"
    );
    assert_eq!(short_units("base", wei(310_000_000_000)), "0.00000031 ETH");
    assert_eq!(short_units("hyperevm", wei(10u64.pow(18))), "1 HYPE");
    assert_eq!(short_units("base", wei(999_999_999_999_999_999)), "1 ETH");
}

#[test]
fn the_signed_text_has_one_line_per_network_base_first() {
    // What moves there, the guardian, package access, fees per the network they are paid on.
    let lines = signed_lines(&record().terms.lines);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("Base: guardian up to "), "{lines:?}");
    assert!(
        lines[0].contains("package access to your provider up to"),
        "{lines:?}"
    );
    assert!(
        lines[1].starts_with("HyperEVM: gas moved to your agent up to "),
        "{lines:?}"
    );
    assert!(lines[1].contains("ETH, fees up to "), "{lines:?}");
}

#[test]
fn four_networks_share_one_line_and_the_amounts_are_totals() {
    // The 5-6 line limit holds with many networks.
    let on = |chain: &str, id: u64| Line {
        id: format!("gas_route:{chain}"),
        chain: chain.into(),
        chain_id: id,
        ..route_line()
    };
    let lines = vec![
        on("hyperevm", 999),
        on("arbitrum", 42161),
        on("mainnet", 1),
        guardian_line(),
        access_line(Some(a(3))),
    ];
    let out = signed_lines(&lines);
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(out[0].starts_with("Networks: Base, "), "{out:?}");
    for chain in ["hyperevm", "arbitrum", "mainnet"] {
        let name = crate::kit_chain::display_name(chain);
        assert!(out[0].contains(name.as_str()), "{out:?}");
    }
    // Three routes of 1000 wei each, summed; the fee is every line's.
    assert!(
        out[1].starts_with("In total: gas moved to your agent up to 0.000000000000003 ETH"),
        "{out:?}"
    );
    assert!(out[1].contains("fees up to"), "{out:?}");
    // Base is named even when it has no line of its own.
    let no_base = vec![
        on("hyperevm", 999),
        on("arbitrum", 42161),
        on("mainnet", 1),
        on("optimism", 10),
    ];
    assert!(signed_lines(&no_base)[0].starts_with("Networks: Base, "));
    // Three networks still get a line each.
    assert_eq!(signed_lines(&lines[1..]).len(), 3);
}
