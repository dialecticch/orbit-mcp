//! Connecting an existing Safe: only a Safe that answers, never one the user doesn't control
//! without saying so, and no request for money until Orbit knows it is the user's.
use super::*;
use crate::onboard::{
    connected_safe,
    owner_pin::{OwnerPin, PinSource},
    quick_setup::{ExpectedOwners, QuickSetupState, Receipt, Store},
    reference_rpc,
    rpc_stub_tests_support::{self as rpc, Stub},
};
use crate::tools::ConfigureSafeChain;
use alloy::primitives::{Address, address};

const SAFE: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
const USER: Address = Address::repeat_byte(0xa1);
const STRANGER: Address = Address::repeat_byte(0xee);
const OTHER_SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);

fn network(owners: Option<Address>) -> Stub {
    let s = rpc::state(100, 7);
    if let Some(o) = owners {
        let mut st = s.lock().unwrap();
        st.owners.insert(SAFE, (vec![o], 1));
        st.code_also.push(SAFE);
        drop(st);
        rpc::enable_module(&s, SAFE, MODULE);
    }
    s
}

/// A service whose Base connection is `url`. Its config is not on disk yet.
async fn service(dir: &std::path::Path, url: &str) -> Service {
    let url = url.to_string();
    crate::tools::tests::offline_service_with(dir, |s| {
        s.rpc_urls
            .insert("base".into(), crate::settings::Endpoints::One(url));
    })
    .await
}

async fn connect(svc: &Service, apply: bool) -> Result<serde_json::Value, McpError> {
    let r = svc
        .configure_safe(Parameters(ConfigureSafeArgs {
            safe: SAFE.to_checksum(None),
            chains: Some(vec![ConfigureSafeChain {
                chain: "base".into(),
                rpc: None,
                module: None,
            }]),
            apply_config: Some(apply),
            disconnect: None,
        }))
        .await?;
    Ok(serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap())
}

/// The setup receipts of a Safe Orbit created and handed to `owner`.
fn finished_setup(state: &std::path::Path, chain: &str, safe: Address, owner: Address) {
    let store = Store::new(state.join("quick-setup"));
    let receipt = |state: &str, extra: serde_json::Value| -> Receipt {
        let mut v = serde_json::json!({"state": state, "chain": chain, "detail": {}, "at": 1});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    };
    store
        .put(&receipt(
            "safe_deployed",
            serde_json::json!({"actual": safe}),
        ))
        .unwrap();
    let mut transferred = receipt("ownership_transferred", serde_json::json!({}));
    transferred.expected_owners = Some(ExpectedOwners {
        signers: vec![owner],
        threshold: 1,
        operator: Address::repeat_byte(0x0b),
    });
    assert_eq!(transferred.state, QuickSetupState::OwnershipTransferred);
    store.put(&transferred).unwrap();
}

fn marked(dir: &std::path::Path) -> bool {
    dir.join("connected-safes").exists()
}

/// The configured Safe `base-safe`, put in place whether or not the test build took the written
/// config at its reload.
fn configured(svc: &Service) {
    let mut s = svc.inner.settings.write().unwrap();
    let mut m = s.machines["demo"].clone();
    m.chain = "base".into();
    m.safe = SAFE;
    m.default_context = false;
    s.machines.insert("base-safe".into(), m);
}

fn code(e: &McpError) -> &str {
    e.data.as_ref().unwrap()["code"].as_str().unwrap()
}

#[tokio::test]
async fn an_address_that_is_no_safe_is_refused_and_nothing_is_saved() {
    let contract = network(None);
    contract.lock().unwrap().code_also.push(SAFE);
    for (stub, expected) in [
        (network(None), "no_safe_at_address"),
        (contract, "not_a_safe"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), &rpc::serve(stub).await).await;
        let e = connect(&svc, true).await.unwrap_err();
        assert_eq!(code(&e), expected, "{}", e.message);
        assert!(e.message.contains("nothing was saved"), "{}", e.message);
        assert!(!svc.settings().config_path().exists());
        assert!(!marked(dir.path()));
    }
}

#[tokio::test]
async fn a_network_that_cannot_be_read_saves_nothing_and_says_try_again() {
    let busy = network(Some(USER));
    busy.lock().unwrap().call_error = Some("header not found".into());
    for url in [
        "http://127.0.0.1:1".to_string(),
        // The address has code, and the calls to it get no answer: not a verdict on the wallet.
        rpc::serve(busy).await,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), &url).await;
        let e = connect(&svc, true).await.unwrap_err();
        assert_eq!(code(&e), "safe_unreadable", "{}", e.message);
        assert!(e.message.contains("Try again"), "{}", e.message);
        assert!(!svc.settings().config_path().exists());
        // A dry run never says it would connect it.
        let v = connect(&svc, false).await.unwrap();
        assert_eq!(v["config"]["would_write"], serde_json::json!([]), "{v}");
        assert!(v["next"].as_str().unwrap().contains("refused"), "{v}");
    }
}

/// The reference connections decide who controls it, not a connection the agent may have supplied.
#[tokio::test]
async fn the_reference_connections_decide_who_controls_it() {
    let dir = tempfile::tempdir().unwrap();
    finished_setup(dir.path(), "mainnet", OTHER_SAFE, USER);
    let svc = service(dir.path(), &rpc::serve(network(Some(USER))).await).await;
    reference_rpc::set_test_references(vec![rpc::serve(network(Some(STRANGER))).await]);
    let e = connect(&svc, true).await.unwrap_err();
    assert_eq!(code(&e), "not_the_users_safe", "{}", e.message);
    reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let e = connect(&svc, true).await.unwrap_err();
    assert_eq!(code(&e), "safe_unreadable", "{}", e.message);
    assert!(!marked(dir.path()));
}

#[tokio::test]
async fn a_safe_the_users_known_key_does_not_control_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    finished_setup(dir.path(), "mainnet", OTHER_SAFE, USER);
    let svc = service(dir.path(), &rpc::serve(network(Some(STRANGER))).await).await;
    let e = connect(&svc, true).await.unwrap_err();
    assert_eq!(code(&e), "not_the_users_safe", "{}", e.message);
    for key in [USER, STRANGER] {
        assert!(
            e.message.contains(&key.to_checksum(None)),
            "names both keys: {}",
            e.message
        );
    }
    assert!(!svc.settings().config_path().exists());
    assert!(!marked(dir.path()));
}

#[tokio::test]
async fn an_unknown_owner_is_listed_marked_and_never_asked_for_money() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), &rpc::serve(network(Some(STRANGER))).await).await;
    // On disk, so the reload after the write keeps the other Safe.
    let s = svc.settings();
    std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
    let v = connect(&svc, true).await.unwrap();
    let keys = &v["approval_keys"][0];
    assert_eq!(keys["ownership"], "not_confirmed", "{v}");
    assert_eq!(keys["approval_keys"][0], STRANGER.to_checksum(None), "{v}");
    assert!(
        keys["tell_the_user"].as_str().unwrap().contains("Check"),
        "{v}"
    );
    let text = v.to_string();
    for promise in [
        "owner batch",
        "compose_root",
        "UNROOTED",
        "setAllowedInstrRoot",
    ] {
        assert!(!v["next"].to_string().contains(promise), "{text}");
    }
    assert!(marked(dir.path()));

    configured(&svc);
    assert!(connected_safe::not_confirmed(&svc.settings(), "base-safe"));
    // The other configured Safe is untouched.
    assert!(!connected_safe::not_confirmed(&svc.settings(), "demo"));

    // list_safes: no address for the agent; the page's own list keeps it, with the flag.
    let agent = serde_json::to_value(svc.safe_list(true)).unwrap();
    let row = |rows: &serde_json::Value, name: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()
            .clone()
    };
    assert!(row(&agent, "base-safe")["safe"].is_null(), "{agent}");
    assert_eq!(
        row(&agent, "base-safe")["safe_note"],
        connected_safe::NOT_CONFIRMED
    );
    assert!(row(&agent, "demo")["safe"].is_string(), "{agent}");
    let page = serde_json::to_value(svc.safe_list(false)).unwrap();
    assert!(row(&page, "base-safe")["safe"].is_string(), "{page}");
    assert_eq!(row(&page, "base-safe")["ownership_not_confirmed"], true);
    assert!(row(&page, "demo")["ownership_not_confirmed"].is_null());
    // A wallet Orbit can't confirm is said to be that, and nothing else.
    for rows in [&agent, &page] {
        assert!(row(rows, "base-safe")["not_set_up"].is_null(), "{rows}");
        assert!(row(rows, "demo")["not_set_up"].is_null(), "{rows}");
    }

    // get_first_action and get_onboarding_status: nothing asks for money.
    #[cfg(feature = "write")]
    let first = Some(
        svc.get_first_action(Parameters(
            serde_json::from_value(serde_json::json!({"safe": "base-safe"})).unwrap(),
        ))
        .await
        .unwrap(),
    );
    // The read-only build has no first action.
    #[cfg(not(feature = "write"))]
    let first: Option<CallToolResult> = None;
    let status = svc
        .get_onboarding_status(Parameters(OnboardingStatusArgs {
            detail: Some(true),
            machine: Some("base-safe".into()),
            chain: None,
        }))
        .await
        .unwrap();
    let first = first.map(|r| ("first action", r));
    for (what, r) in first.into_iter().chain([("status", status)]) {
        let text = r.content[0].as_text().unwrap().text.clone();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["ownership_not_confirmed"], true, "{what}: {v}");
        assert_eq!(
            v["next"],
            connected_safe::not_confirmed_next(true),
            "{what}: {v}"
        );
        assert!(
            !text.contains("deposit into the Safe") && !text.contains("Fund this Safe"),
            "{what}: {text}"
        );
    }
}

/// An unconfirmed wallet leaves the place, the name and the default free for the wallet setup
/// makes. That one is then saved beside it, is the default, and stays it after a reload; the
/// unconfirmed one stays listed with its mark.
#[tokio::test]
async fn setup_saves_its_wallet_beside_an_unconfirmed_one() {
    use crate::onboard::corridor::{ExistingMachine, record_deployed_safe};
    for starter in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let url = rpc::serve(network(Some(STRANGER))).await;
        let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
            s.rpc_urls
                .insert("base".into(), crate::settings::Endpoints::One(url));
            let mut placeholder = s.machines["demo"].clone();
            s.machines.clear();
            if starter {
                placeholder.safe = Address::ZERO;
                placeholder.module = Address::ZERO;
                placeholder.default_context = true;
                s.machines.insert("my-safe".into(), placeholder);
            }
        })
        .await;
        let path = svc.settings().config_path();
        std::fs::write(&path, toml::to_string(&svc.settings()).unwrap()).unwrap();
        connect(&svc, true).await.unwrap();
        let load = || {
            let mut s = crate::settings::Settings::load_from(&path).unwrap();
            s.state_dir = Some(dir.path().to_path_buf());
            s
        };
        let s = load();
        let name = "base-safe-2266";
        assert_eq!(s.machines[name].safe, SAFE);
        assert!(!s.machines[name].default_context);
        assert_eq!(s.machines.contains_key("my-safe"), starter);
        assert!(connected_safe::not_confirmed(&s, name));
        crate::onboard::setup_scope::validate(&s, "base", None).unwrap();
        // It stands for no finished setup: the new wallet waits for the owner's start.
        #[cfg(feature = "write")]
        for chain in ["base", "mainnet"] {
            let store = crate::onboard::quick_setup::Store::new(s.state_dir().join("quick-setup"));
            let waits = |started| {
                crate::tools::write_tools::owner_start_needed_on_host(&s, &store, chain, started)
            };
            assert!(waits(false) && !waits(true), "{chain}");
        }

        let made = Address::repeat_byte(0x77);
        record_deployed_safe(
            &path,
            "base",
            made,
            Address::repeat_byte(0x78),
            &ExistingMachine::from_settings(&s),
            1_700_000_000,
            Some(7),
        )
        .unwrap();
        let s = load();
        assert_eq!(s.machines["base-safe"].safe, made);
        assert_eq!(s.default_machine(), Some("base-safe"), "starter {starter}");
        assert_eq!(s.machines[name].safe, SAFE);
        assert!(connected_safe::not_confirmed(&s, name));
    }
}

/// What only tells the user about their wallets never gives a marked wallet's address in full, and
/// the status doesn't call the new setup it offers needless. A step for exactly that Safe keeps it.
#[tokio::test]
async fn chat_answers_give_no_address_of_an_unconfirmed_wallet_to_copy() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), &rpc::serve(network(Some(STRANGER))).await).await;
    configured(&svc);
    svc.inner
        .settings
        .write()
        .unwrap()
        .machines
        .get_mut("base-safe")
        .unwrap()
        .module = MODULE;
    let full = format!("{SAFE:#x}");
    let status = async |named: Option<&str>| {
        let args = OnboardingStatusArgs {
            detail: Some(true),
            machine: named.map(Into::into),
            chain: Some("base".into()),
        };
        let sent = serde_json::json!({"safe": named}).as_object().cloned();
        let r = connected_safe::hold_outcome(
            &svc.settings(),
            "get_onboarding_status",
            sent.as_ref(),
            svc.get_onboarding_status(Parameters(args)).await,
        )
        .unwrap();
        r.content[0].as_text().unwrap().text.clone()
    };
    // Without a mark the address is there, and this network needs no new setup.
    let text = status(Some("base-safe")).await;
    assert!(text.to_lowercase().contains(&full), "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(v["quick_setup"]["base"]["not_needed"].is_string(), "{v}");

    connected_safe::mark(dir.path(), 8453, SAFE, &[STRANGER]).unwrap();
    for named in [Some("base-safe"), Some("demo"), None] {
        let text = status(named).await;
        assert!(!text.to_lowercase().contains(&full), "{named:?}: {text}");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(v["quick_setup"]["base"].is_object(), "{named:?}: {v}");
        assert!(v["quick_setup"]["base"]["not_needed"].is_null(), "{v}");
    }

    let answer = serde_json::json!({"rows": [
        {"safe": "base-safe", "safe_address": SAFE.to_checksum(None)},
        {"safe": "demo", "safe_address": OTHER_SAFE.to_checksum(None)},
    ], "note": format!("[safes.base-safe] = {full}.")});
    let through = |tool: &str| {
        let text = serde_json::to_string(&answer).unwrap();
        let sent = CallToolResult::success(vec![Content::text(text)]);
        let r = connected_safe::hold_outcome(&svc.settings(), tool, None, Ok(sent)).unwrap();
        serde_json::from_str::<serde_json::Value>(&r.content[0].as_text().unwrap().text).unwrap()
    };
    for tool in ["get_balances", "get_portfolio", "health_check"] {
        let v = through(tool);
        assert_eq!(v["rows"][0]["safe_address"], "0xf39F\u{2026}2266", "{tool}");
        assert_eq!(v["rows"][1], answer["rows"][1], "{tool}");
        assert_eq!(
            v["note"], "[safes.base-safe] = 0xf39f\u{2026}2266.",
            "{tool}"
        );
    }
    assert_eq!(through("finalize_setup"), answer);
}

/// A record taken from the network says who controls the Safe, not that the user does.
#[tokio::test]
async fn only_a_signed_record_clears_the_mark() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    configured(&svc);
    connected_safe::mark(dir.path(), 8453, SAFE, &[STRANGER]).unwrap();
    let pins = dir.path().join("owner-pins");
    let record = |source| {
        let pin = OwnerPin::new(8453, SAFE, &[STRANGER], 1, source).unwrap();
        std::fs::create_dir_all(&pins).unwrap();
        std::fs::write(
            crate::onboard::owner_pin::path(dir.path(), 8453, SAFE),
            serde_json::to_vec(&pin).unwrap(),
        )
        .unwrap();
    };
    record(PinSource::Reference);
    assert!(connected_safe::not_confirmed(&svc.settings(), "base-safe"));
    record(PinSource::OwnerPage);
    assert!(!connected_safe::not_confirmed(&svc.settings(), "base-safe"));
    // A mark that can't be read counts.
    std::fs::remove_dir_all(&pins).unwrap();
    std::fs::write(
        dir.path()
            .join("connected-safes")
            .join(format!("8453-{SAFE:x}.json")),
        "{",
    )
    .unwrap();
    assert!(connected_safe::not_confirmed(&svc.settings(), "base-safe"));
}

/// Normal case 1: another wallet the user's known key controls connects with no mark.
#[tokio::test]
async fn a_wallet_the_users_known_key_controls_connects_without_a_question() {
    let dir = tempfile::tempdir().unwrap();
    finished_setup(dir.path(), "mainnet", OTHER_SAFE, USER);
    let svc = service(dir.path(), &rpc::serve(network(Some(USER))).await).await;
    let v = connect(&svc, true).await.unwrap();
    assert_eq!(v["approval_keys"][0]["ownership"], "known", "{v}");
    assert!(!marked(dir.path()));
    assert!(
        !v["next"]
            .as_str()
            .unwrap()
            .contains(connected_safe::NOT_CONFIRMED_NEXT),
        "{v}"
    );
}

/// Normal case 2: the wallet Orbit created, connected again from a restored state folder, even
/// when its approval keys changed since (the owner record's own check handles that).
#[tokio::test]
async fn a_wallet_orbit_created_reconnects_from_a_restored_state_folder() {
    for owner_now in [USER, STRANGER] {
        let dir = tempfile::tempdir().unwrap();
        finished_setup(dir.path(), "base", SAFE, USER);
        let svc = service(dir.path(), &rpc::serve(network(Some(owner_now))).await).await;
        let v = connect(&svc, true).await.unwrap();
        assert_eq!(v["approval_keys"][0]["ownership"], "known", "{v}");
        assert!(!marked(dir.path()));
    }
}

/// Normal case 3: a wallet already configured by an earlier version (our agents' wallets) has no
/// mark, whatever Orbit has on record for it, and keeps its address.
#[tokio::test]
async fn a_wallet_configured_before_this_check_is_never_marked() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    configured(&svc);
    assert!(!connected_safe::not_confirmed(&svc.settings(), "base-safe"));
    let rows = serde_json::to_value(svc.safe_list(true)).unwrap();
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|r| r["safe"].is_string() && r["safe_note"].is_null()),
        "{rows}"
    );
}

/// Every sentence in Orbit's source that asks for money or names a deposit address is held back
/// for a wallet Orbit can't confirm (`MONEY_REQUESTS`), or is listed here with why it isn't about
/// sending money to a Safe. A new one fails this test until it is put in one of the two.
#[test]
fn every_request_for_money_is_held_back_or_is_about_something_else() {
    let asks = regex::Regex::new(
        r"(?i)\b(deposit (into|usdc|to|address|creates)|fund (the|this|that|your|it|them)\b|add(s|ed)? (more )?(funds|usdc|money|gas|wrapped)|add(s|ed)? .{0,20}to the safe\b|send .{0,40}(hype|eth|usdc|assets|funds|money).{0,30} to|ask (the (owner|user)|them) (to (send|fund|add|deposit)|for usdc)|top up (the|your) (safe|wallet)|needs? (more|a little) (hype|usdc|eth|funds)|hold enough usdc)",
    )
    .unwrap();
    // Not a request to send money to the user's Safe.
    let other: &[(&str, &[&str])] = &[
        (
            "gas for a wallet Orbit made itself: the agent's or the guardian's",
            &[
                "fund that operator address",
                "fund this address with a little gas",
                "fund the operator",
                "fund the agent",
                "fund the guardian",
                "create the operator key and fund it",
                "fund the remaining native gas directly",
                "add gas to",
                "add gas for",
                "add gas top up",
                "may fund this plan",
            ],
        ),
        (
            "says not to ask, or that nothing needs funding",
            &[
                "don't ask the user to fund",
                "don't ask the owner to fund",
                "don't send money to it",
                "shouldn't send money to it",
                "won't add money to",
                "the safe cannot fund this fixed native top-up yet, and you can fix this yourself",
            ],
        ),
        (
            "what the agent may do with money already there",
            &[
                "swap to usdc, send the usdc to the other network",
                "your agent may send funds to",
                "your agent could send funds to",
                "lets your agent send funds to",
                "from the safe to hypercore",
                "from your wallet to hypercore",
                "any funded address can send this",
                "it waits for the wallet's first deposit to hyperliquid",
                "orbit will send the gas left",
            ],
        ),
        (
            "refuses an address, or checks one; nobody is asked for anything",
            &[
                "hypercore deposit address",
                "deposit token, wallet or shared amount",
                "is not a full 42-character 0x address",
                "the deposit address is a completion fact",
            ],
        ),
        (
            "says which actions are refused right now; nobody is asked for anything",
            &[
                "actions that add money are refused until it can be",
                "the loss check has stopped actions that add money",
            ],
        ),
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![root.clone()];
    let mut read = 0;
    let mut loose = Vec::new();
    let own_tests =
        regex::Regex::new(r"\n#\[cfg\((all\()?test[^\n]*\]\n(pub(\(crate\))? )?mod \w+ \{")
            .unwrap();
    let continued = regex::Regex::new(r"\\\n\s*").unwrap();
    while let Some(path) = files.pop() {
        if path.is_dir() {
            if path != root.join("owner").join("web") {
                files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            }
            continue;
        }
        let name = path.strip_prefix(&root).unwrap().display().to_string();
        if !name.ends_with(".rs") || name.contains("test") || name.contains("acceptance") {
            continue;
        }
        read += 1;
        let source = std::fs::read_to_string(&path).unwrap();
        // Up to the file's own tests, with continued strings joined.
        let code = own_tests.split(&source).next().unwrap();
        let code = continued.replace_all(code, "");
        for line in code.lines().map(str::trim) {
            if line.starts_with("//") || !line.contains('"') || !asks.is_match(line) {
                continue;
            }
            let lower = line.to_lowercase();
            // A phrase of the list itself.
            let listed = name.ends_with("connected_safe.rs");
            // A tool's description says what it does; the agent's own steps are in its answers.
            let description = line.starts_with("description =");
            if !listed
                && !description
                && !connected_safe::asks_for_money(line)
                && !other
                    .iter()
                    .any(|(_, w)| w.iter().any(|w| lower.contains(w)))
            {
                loose.push(format!("{name}: {line}"));
            }
        }
    }
    assert!(read > 200, "read only {read} files");
    assert!(
        loose.is_empty(),
        "{} requests for money that a wallet Orbit can't confirm would still show; add each to \
         connected_safe::MONEY_REQUESTS, or above with why it isn't one:\n{}",
        loose.len(),
        loose.join("\n")
    );
    // What a held answer says is never held itself.
    for said in [
        connected_safe::NOT_CONFIRMED,
        connected_safe::NOT_CONFIRMED_NEXT,
        connected_safe::OUT_FIRST,
    ] {
        assert!(!connected_safe::asks_for_money(said));
    }
}

/// The exit every answer passes: about the marked Safe each request for money goes, by the Safe a
/// row names, and every other Safe's answer is untouched.
#[tokio::test]
async fn an_answer_about_an_unconfirmed_wallet_leaves_without_a_request_for_money() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    configured(&svc);
    let args = |safe: &str| serde_json::json!({"safe": safe}).as_object().cloned();
    let hype = crate::perp_markets::core_hype_step(None);
    let answer = serde_json::json!({"rows": [
        {"machine": "base-safe", "action": hype, "amount": 5},
        {"machine": "demo", "action": hype},
    ], "note": "Your Safe holds none, so it can't refill until some WETH is added to the Safe."});
    // No mark: nothing changes, whatever the Safe.
    let mut v = answer.clone();
    assert!(!connected_safe::hold_answer(
        &svc.settings(),
        "health_check",
        args("base-safe").as_ref(),
        &mut v
    ));
    assert_eq!(v, answer);

    connected_safe::mark(dir.path(), 8453, SAFE, &[STRANGER]).unwrap();
    let mut v = answer.clone();
    connected_safe::hold_answer(
        &svc.settings(),
        "health_check",
        args("base-safe").as_ref(),
        &mut v,
    );
    assert_eq!(v["rows"][0]["action"], connected_safe::NOT_CONFIRMED);
    assert_eq!(v["rows"][0]["amount"], 5);
    assert_eq!(v["rows"][1]["action"], answer["rows"][1]["action"]);
    assert_eq!(v["note"], connected_safe::NOT_CONFIRMED);
    // Asked about the other Safe: only the marked row changes.
    let mut v = answer.clone();
    connected_safe::hold_answer(
        &svc.settings(),
        "health_check",
        args("demo").as_ref(),
        &mut v,
    );
    assert_eq!(v["note"], answer["note"]);
    assert_eq!(v["rows"][0]["action"], connected_safe::NOT_CONFIRMED);

    // A refusal's sentence and its next step too.
    let refusal = McpError::invalid_params(
        "Hyperliquid needs a little HYPE on your Hyperliquid spot account",
        Some(serde_json::json!({"code": "core_hype_missing", "next": hype})),
    );
    let e = connected_safe::hold_outcome(
        &svc.settings(),
        "simulate_action",
        args("base-safe").as_ref(),
        Err(refusal),
    )
    .unwrap_err();
    assert_eq!(e.message, connected_safe::NOT_CONFIRMED);
    let data = e.data.unwrap();
    assert_eq!(data["next"], connected_safe::NOT_CONFIRMED);
    assert_eq!(data["code"], "core_hype_missing");
}

/// Both exits use it: the agent's tool calls and the owner page's.
#[test]
fn chat_and_the_page_both_pass_the_exit() {
    let count = |s: &str, what: &str| s.matches(what).count();
    assert_eq!(
        count(include_str!("mod.rs"), "connected_safe::hold_outcome("),
        1
    );
    assert_eq!(
        count(
            include_str!("../owner/console.rs"),
            "connected_safe::hold_answer("
        ),
        1
    );
}

/// The connect answer never promises the owner batch for a Safe with no modules. Uses discovery's
/// own sentence, so a change there shows here.
#[test]
fn the_connect_answer_promises_no_setup_step() {
    let source = include_str!("../onboard/discover.rs");
    assert!(source.contains("{} has NO modules enabled"));
    let line = super::connected_identification(
        "base-safe: 0x01 has NO modules enabled \u{2014} NORMAL before onboarding: the owner batch",
    );
    assert!(
        line.starts_with("base-safe: 0x01 has no modules enabled"),
        "{line}"
    );
    assert!(
        !line.contains("batch") && !line.contains("NORMAL"),
        "{line}"
    );
    assert_eq!(super::connected_identification("other"), "other");
}

/// A Safe's own record doesn't make it the user's when every key in it is one Orbit holds, or when
/// Orbit can't read which keys it holds.
#[tokio::test]
async fn a_record_of_keys_orbit_holds_or_cannot_check_is_not_the_users() {
    let judge = |svc: &Service, owner| connected_safe::judge(&svc.settings(), 8453, SAFE, &[owner]);
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    finished_setup(dir.path(), "base", SAFE, USER);
    assert_eq!(judge(&svc, STRANGER), connected_safe::Ownership::Known);
    // The record's only key is the agent's own.
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.machines.get_mut("demo").unwrap().operator_address = Some(USER);
    }
    assert_eq!(judge(&svc, USER), connected_safe::Ownership::NotConfirmed);

    // The key folder can't be read.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    finished_setup(dir.path(), "base", SAFE, USER);
    let folder = svc.settings().state_dir().join("proposer-keys");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::write(&folder, "not a folder").unwrap();
    assert!(crate::held_addresses::HeldAddresses::collect(&svc.settings(), None).is_err());
    assert_eq!(judge(&svc, USER), connected_safe::Ownership::NotConfirmed);
}

/// A Safe without Orbit's module is refused, whoever controls it, with nothing saved: Orbit could
/// neither read nor use it. A dry run says it would be refused.
#[tokio::test]
async fn a_safe_without_orbits_module_is_refused_and_nothing_is_saved() {
    for known in [false, true] {
        let stub = network(Some(USER));
        rpc::no_modules(&stub, SAFE);
        let dir = tempfile::tempdir().unwrap();
        if known {
            finished_setup(dir.path(), "mainnet", OTHER_SAFE, USER);
        }
        let svc = service(dir.path(), &rpc::serve(stub).await).await;
        let e = connect(&svc, true).await.unwrap_err();
        assert_eq!(code(&e), "no_orbit_module", "{}", e.message);
        assert!(e.message.contains("nothing was saved"), "{}", e.message);
        assert!(e.message.contains("a new wallet"), "{}", e.message);
        assert!(!svc.settings().config_path().exists());
        assert!(!marked(dir.path()));
        let v = connect(&svc, false).await.unwrap();
        assert_eq!(v["config"]["would_write"], serde_json::json!([]), "{v}");
        assert_eq!(v["chains"][0]["orbits_module"], "not_there", "{v}");
        assert!(v["next"].as_str().unwrap().contains("refused"), "{v}");
    }
}

/// "It isn't there" is said only after a read that says so: a list or a module that gives no answer
/// saves nothing and says to try again.
#[tokio::test]
async fn a_module_that_cannot_be_checked_saves_nothing_and_says_try_again() {
    let list = network(Some(USER));
    // The Safe and its owners answer; its module list gets an error that is no verdict.
    {
        let mut st = list.lock().unwrap();
        st.calls.retain(|(to, _), _| *to != SAFE);
        st.unknown_call_error = Some("header not found".into());
    }
    let module = network(Some(USER));
    {
        let mut st = module.lock().unwrap();
        st.calls.retain(|(to, _), _| *to != MODULE);
        st.unknown_call_error = Some("header not found".into());
    }
    for stub in [list, module] {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), &rpc::serve(stub).await).await;
        let e = connect(&svc, true).await.unwrap_err();
        assert_eq!(code(&e), "module_unreadable", "{}", e.message);
        assert!(e.message.contains("Try again"), "{}", e.message);
        assert!(!svc.settings().config_path().exists());
        assert!(!marked(dir.path()));
    }
}

/// A module that answers as Orbit's but isn't enabled on this Safe is another wallet's.
#[tokio::test]
async fn a_supplied_module_the_safe_has_not_enabled_is_refused() {
    let stub = network(Some(USER));
    rpc::no_modules(&stub, SAFE);
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), &rpc::serve(stub).await).await;
    let e = svc
        .configure_safe(Parameters(ConfigureSafeArgs {
            safe: SAFE.to_checksum(None),
            chains: Some(vec![ConfigureSafeChain {
                chain: "base".into(),
                rpc: None,
                module: Some(MODULE.to_checksum(None)),
            }]),
            apply_config: Some(true),
            disconnect: None,
        }))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "no_orbit_module", "{}", e.message);
    assert!(!svc.settings().config_path().exists());
}

/// The exception: a wallet from this installation's own setup, brought back while that setup was
/// still open, connects without a module as before. A setup record that can't be read doesn't
/// count as one.
#[tokio::test]
async fn a_wallet_from_an_open_setup_here_reconnects_without_a_module() {
    let stub = network(Some(USER));
    rpc::no_modules(&stub, SAFE);
    let url = rpc::serve(stub).await;
    let dir = tempfile::tempdir().unwrap();
    finished_setup(dir.path(), "base", SAFE, USER);
    let svc = service(dir.path(), &url).await;
    let v = connect(&svc, true).await.unwrap();
    assert!(v["chains"][0]["module"].is_null(), "{v}");
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("get_onboarding_status"),
        "{v}"
    );
    assert!(svc.settings().config_path().exists());

    let dir = tempfile::tempdir().unwrap();
    let records = dir.path().join("quick-setup").join("mainnet");
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(records.join("safe_deployed.json"), "{").unwrap();
    let svc = service(dir.path(), &url).await;
    assert!(connect(&svc, true).await.is_err());
    assert!(!svc.settings().config_path().exists());
}

/// A module record that names no Safe is nobody's: it lets no Safe through, and still keeps the
/// strict rules of one that may have been set up.
#[test]
fn a_module_record_that_names_no_safe_lets_none_through() {
    use crate::onboard::quick_setup::{MODULE_SAFE_KEY, QuickSetupState, Receipt, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("quick-setup"));
    let safe = Address::repeat_byte(0x5a);
    let mut receipt = Receipt {
        state: QuickSetupState::ModuleDeployed,
        chain: "base".into(),
        predicted: None,
        actual: Some(Address::repeat_byte(0x6b)),
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    };
    store.put(&receipt).unwrap();
    assert_eq!(store.set_up_here("base", safe), Ok(false));
    assert_eq!(store.module_recorded_for("base", safe), Ok(true));

    receipt
        .detail
        .insert(MODULE_SAFE_KEY.into(), safe.to_checksum(None));
    store.put(&receipt).unwrap();
    assert_eq!(store.set_up_here("base", safe), Ok(true));
    let other = Address::repeat_byte(0x5b);
    assert_eq!(store.set_up_here("base", other), Ok(false));
}

/// Taken out and connected again: judged by the same check, and marked again.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_wallet_taken_out_is_judged_and_marked_again_when_connected_again() {
    let dir = tempfile::tempdir().unwrap();
    let stub = network(Some(STRANGER));
    {
        // This Orbit has no key yet; the module is still asked whether it is Orbit's.
        use crate::chain::module::IMakinaXModule as M;
        use alloy::sol_types::{SolCall as _, SolValue as _};
        let account = Address::ZERO;
        for call in [
            M::isOperatorCall(account).abi_encode(),
            M::isGuardianCall { account }.abi_encode(),
        ] {
            let mut st = stub.lock().unwrap();
            st.calls.insert((MODULE, call), false.abi_encode());
        }
    }
    let url = rpc::serve(stub).await;
    reference_rpc::set_test_references(vec![url.clone()]);
    let svc = service(dir.path(), &url).await;
    // The only other wallet has no role to ask about here; what matters is the connected one.
    let s = svc.settings();
    std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
    connect(&svc, true).await.unwrap();
    let name = "base-safe-2266";
    assert!(connected_safe::not_confirmed(&svc.settings(), name));
    let out = |svc: &Service| {
        let args =
            serde_json::from_value(serde_json::json!({"safe": name, "disconnect": true})).unwrap();
        let svc = svc.clone();
        async move { svc.disconnect_wallet(args).await }
    };
    out(&svc).await.unwrap();
    assert!(!svc.settings().machines.contains_key(name));
    // A lost mark would come back too.
    std::fs::remove_dir_all(dir.path().join("connected-safes")).unwrap();
    let v = connect(&svc, true).await.unwrap();
    assert_eq!(v["approval_keys"][0]["ownership"], "not_confirmed", "{v}");
    assert!(connected_safe::not_confirmed(&svc.settings(), name));
    out(&svc).await.unwrap();
    // Refused when the user's key is known by now and doesn't control it.
    finished_setup(dir.path(), "mainnet", OTHER_SAFE, USER);
    let e = connect(&svc, true).await.unwrap_err();
    assert_eq!(code(&e), "not_the_users_safe", "{}", e.message);
}
